//! 端末のコマンドの振り分け
use moyai::app::App;
use moyai::foundation::infrastructure::platform::{catch_termination, Console, Output, Platform};
use moyai::membership::infrastructure::daemon_socket::UnixDaemonLink;
use std::sync::Arc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = Arc::new(Console);
    let needs_root = matches!(
        args.first().map(String::as_str),
        Some("install" | "join" | "apply" | "uninstall" | "move" | "daemon")
    );
    if needs_root && !nix::unistd::geteuid().is_root() {
        out.error("root で実行してください（sudo moyai …）");
        std::process::exit(1);
    }
    let platform = Platform::real();
    let link = UnixDaemonLink { fs: platform.fs.clone() };
    let app = Arc::new(App::new(platform, out.clone()));
    // daemon は moyai.service が使う
    if args.first().map(String::as_str) == Some("daemon") {
        if let Err(e) = app.daemon(([0, 0, 0, 0], 8740).into()) {
            out.error(&format!("常駐プロセスを起動できません（{e}）"));
            std::process::exit(1);
        }
        return;
    }
    if args.first().map(String::as_str) == Some("move") {
        catch_termination();
    }
    std::process::exit(app.command(&args, &link));
}
