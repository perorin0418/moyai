//! install・join・apply・uninstall の引数の解析と実行
use crate::foundation::infrastructure::platform::Output;
use crate::membership::application::ports::DaemonLink;
use crate::membership::application::{CommandError, InstallOptions, Membership};
use std::net::Ipv4Addr;

pub const USAGE: &str = "使い方：
  sudo moyai install [--config <パス>] [--self <IP>] [--fresh]   最初の 1 台で共有ストレージを始める
  sudo moyai join <参加中の PC の IP> [--self <IP>]              この PC を参加させる
  sudo moyai apply [--config <パス>]                             書き換えた設定ファイルを全 PC に配る
  sudo moyai move <プロジェクト> <移し先の PC の IP>             プロジェクトの実体を別の PC へ移す
  moyai status                                                   各 PC と設定の状態を表示する
  sudo moyai uninstall                                           moyai が置いたものを取り除く";

fn usage(message: &str) -> CommandError {
    CommandError { code: 2, message: format!("{message}\n{USAGE}") }
}

#[derive(Default)]
struct Args {
    positional: Vec<String>,
    config: Option<String>,
    self_ip: Option<Ipv4Addr>,
    fresh: bool,
}

fn ip(text: &str) -> Result<Ipv4Addr, CommandError> {
    text.parse().map_err(|_| usage(&format!("「{text}」は IPv4 アドレスではありません")))
}

/// `allowed` は、そのコマンドで使えるオプション
fn parse(args: &[String], allowed: &[&str]) -> Result<Args, CommandError> {
    let mut out = Args::default();
    let mut iter = args.iter();
    while let Some(a) = iter.next() {
        if a.starts_with("--") && !allowed.contains(&a.as_str()) {
            return Err(usage(&format!("オプション {a} は使えません")));
        }
        let mut value = || iter.next().ok_or_else(|| usage(&format!("{a} の値がありません")));
        match a.as_str() {
            "--fresh" => out.fresh = true,
            "--config" => {
                let v = value()?;
                out.config = Some(match std::env::current_dir() {
                    Ok(dir) if !v.starts_with('/') => dir.join(v).display().to_string(),
                    _ => v.clone(),
                });
            }
            "--self" => out.self_ip = Some(ip(value()?)?),
            _ => out.positional.push(a.clone()),
        }
    }
    Ok(out)
}

fn run_command(
    membership: &Membership,
    link: &dyn DaemonLink,
    command: &str,
    rest: &[String],
) -> Result<(), CommandError> {
    let no_extra = |a: &Args| {
        if a.positional.is_empty() {
            Ok(())
        } else {
            Err(usage("余分な引数があります"))
        }
    };
    match command {
        "install" => {
            let a = parse(rest, &["--config", "--self", "--fresh"])?;
            no_extra(&a)?;
            membership.install(&InstallOptions { config: a.config, self_ip: a.self_ip, fresh: a.fresh })
        }
        "join" => {
            let a = parse(rest, &["--self"])?;
            let [peer] = a.positional.as_slice() else {
                return Err(usage("参加中の PC の IP を 1 つ指定してください"));
            };
            membership.join_command(ip(peer)?, a.self_ip, link)
        }
        "apply" => {
            let a = parse(rest, &["--config"])?;
            no_extra(&a)?;
            membership.apply_file(a.config.as_deref())
        }
        "uninstall" => {
            no_extra(&parse(rest, &[])?)?;
            membership.uninstall(link.join_in_progress())
        }
        _ => Err(usage("コマンドを指定してください")),
    }
}

/// 終了コードを返す（0 は成功、1 は失敗、2 は使い方の誤り）
pub fn run(
    membership: &Membership,
    link: &dyn DaemonLink,
    command: &str,
    rest: &[String],
    out: &dyn Output,
) -> i32 {
    match run_command(membership, link, command, rest) {
        Ok(()) => 0,
        Err(e) => {
            out.error(&e.message);
            e.code
        }
    }
}
