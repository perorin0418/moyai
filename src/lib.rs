//! moyai：複数の Fedora PC のディスクを mergerfs と NFSv4 で 1 つの共有ストレージにする。
//! モジュールの宣言と、コンテキストの結び付けをここにまとめる。

pub mod foundation {
    pub mod infrastructure;
}
pub mod membership {
    pub mod application;
    pub mod domain;
    pub mod infrastructure;
    pub mod presentation;
}
pub mod provisioning {
    pub mod application;
    pub mod domain;
}
pub mod monitoring {
    pub mod application;
    pub mod domain;
    pub mod infrastructure;
}
pub mod console {
    pub mod application;
    pub mod presentation;
}

/// 各コンテキストの結び付け（POL-0006-APPLY-PORT）
pub mod app {
    use crate::console::application::StatusBoard;
    use crate::console::presentation as console;
    use crate::foundation::infrastructure::http::{self, Request, Response};
    use crate::foundation::infrastructure::platform::{Output, Platform};
    use crate::membership::application::ports::DaemonLink;
    use crate::membership::application::Membership;
    use crate::membership::domain::FormatNumber;
    use crate::membership::infrastructure::{daemon_socket, peer_client::HttpPeerClient, state_file::FileStateRepository};
    use crate::membership::presentation::{cli, peer_api};
    use crate::monitoring::application::{DiskCapacity, Monitor, StatusCollector};
    use crate::monitoring::infrastructure::HttpStatusSource;
    use crate::provisioning::application::{InUseChecker, ProjectMover, Provisioner};
    use std::net::SocketAddr;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use std::time::Duration;

    pub const VERSION: &str = env!("CARGO_PKG_VERSION");

    pub struct App {
        pub platform: Platform,
        pub membership: Arc<Membership>,
        pub provisioner: Arc<Provisioner>,
        pub monitor: Arc<Monitor>,
        pub board: StatusBoard,
        pub mover: Arc<ProjectMover>,
        pub out: Arc<dyn Output>,
    }

    impl App {
        pub fn new(platform: Platform, out: Arc<dyn Output>) -> App {
            Self::with_format(platform, out, Membership::default_format())
        }

        pub fn with_format(platform: Platform, out: Arc<dyn Output>, format: FormatNumber) -> App {
            let provisioner =
                Arc::new(Provisioner { platform: platform.clone(), version: VERSION.into() });
            let membership = Arc::new(Membership {
                clock: platform.clock.clone(),
                host: platform.host.clone(),
                repo: Arc::new(FileStateRepository { fs: platform.fs.clone() }),
                apply: provisioner.clone(),
                peers: Arc::new(HttpPeerClient { transport: platform.transport.clone() }),
                disks: Arc::new(DiskCapacity { platform: platform.clone() }),
                in_use: Arc::new(InUseChecker::new(platform.clone())),
                out: out.clone(),
                format,
            });
            let monitor = Arc::new(Monitor::new(platform.clone(), provisioner.clone()));
            let board = StatusBoard {
                membership: membership.clone(),
                collector: StatusCollector {
                    platform: platform.clone(),
                    source: Box::new(HttpStatusSource { transport: platform.transport.clone(), format }),
                },
            };
            let mover = Arc::new(ProjectMover::new(platform.clone(), membership.clone(), out.clone()));
            App { platform, membership, provisioner, monitor, board, mover, out }
        }

        /// 8740 番で受けたリクエスト
        pub fn handle(&self, request: Request) -> Response {
            if request.path().starts_with("/peer/") {
                peer_api::handle(&self.membership, &request)
            } else {
                console::web::handle(&self.board, &request)
            }
        }

        /// 端末のコマンド。終了コードを返す
        pub fn command(&self, args: &[String], link: &dyn DaemonLink) -> i32 {
            let Some((command, rest)) = args.split_first() else {
                self.out.error(cli::USAGE);
                return 2;
            };
            match command.as_str() {
                "status" if rest.is_empty() => console::status(&self.board, self.out.as_ref()),
                "install" | "join" | "apply" | "uninstall" => {
                    cli::run(&self.membership, link, command, rest, self.out.as_ref())
                }
                "move" => self.mover.command(rest),
                "help" | "--help" | "-h" => {
                    self.out.info(cli::USAGE);
                    0
                }
                "--version" | "-V" => {
                    self.out.info(&format!("moyai {VERSION}"));
                    0
                }
                _ => {
                    self.out.error(cli::USAGE);
                    2
                }
            }
        }

        /// 常駐プロセス（moyai.service）
        pub fn daemon(self: Arc<Self>, listen: SocketAddr) -> std::io::Result<()> {
            let app = self.clone();
            http::serve(listen, Arc::new(move |req| app.handle(req)))?;
            daemon_socket::listen(&self.platform.fs, self.membership.clone())?;
            // 監視は、起動の適用（長くかかることがある）を待たずに始める
            let monitor = self.monitor.clone();
            std::thread::spawn(move || monitor.run(&AtomicBool::new(false)));
            self.membership.startup();
            // 中断した移動の後始末は長くかかることがあるので、定期の処理と別に行う
            let mover = self.mover.clone();
            std::thread::spawn(move || mover.recover_interrupted());
            loop {
                self.platform.clock.sleep(Duration::from_secs(5));
                self.membership.tick();
            }
        }
    }
}
