//! console の presentation 層：Web 画面と moyai status
mod pages;
pub mod web;

use crate::console::application::{status_text, StatusBoard};
use crate::foundation::infrastructure::platform::Output;

/// moyai status
pub fn status(board: &StatusBoard, out: &dyn Output) -> i32 {
    let at = board.membership.clock.local();
    let snapshot = board.snapshot();
    status_text::lines(&snapshot, at).iter().for_each(|l| out.info(l));
    0
}
