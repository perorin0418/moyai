//! どのコンテキストにも固有でない処理（コマンドの実行・ファイル・時計・HTTP）。
pub mod command;
pub mod fs;
pub mod http;
pub mod platform;
