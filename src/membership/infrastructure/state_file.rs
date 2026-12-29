//! moyai が持つ状態（/etc/moyai/state.toml と join.toml）の保存
use super::config_file::{self, CONFIG_PATH};
use crate::foundation::infrastructure::fs::Fs;
use crate::membership::application::ports::StateRepository;
use crate::membership::domain::{JoinContext, NodeConfig, PoolConfig};
use chrono::{DateTime, Local};
use std::any::Any;

pub const STATE_PATH: &str = "/etc/moyai/state.toml";
pub const JOIN_PATH: &str = "/etc/moyai/join.toml";
const STATE_LOCK: &str = "/etc/moyai/state.lock";
const APPLY_LOCK: &str = "/etc/moyai/apply.lock";

pub struct FileStateRepository {
    pub fs: Fs,
}

fn error(path: &str, e: impl std::fmt::Display) -> String {
    format!("{path} を読み書きできません（{e}）")
}

impl FileStateRepository {
    fn read_toml<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<Option<T>, String> {
        self.fs
            .read(path)
            .map_err(|e| error(path, e))?
            .map(|text| toml::from_str(&text).map_err(|e| error(path, e)))
            .transpose()
    }

    fn write_toml<T: serde::Serialize>(&self, path: &str, value: &T) -> Result<(), String> {
        let text = toml::to_string(value).map_err(|e| error(path, e))?;
        self.fs.write(path, text.as_bytes()).map_err(|e| error(path, e))
    }

    fn read_all(&self) -> Result<NodeConfig, String> {
        let mut node: NodeConfig = self.read_toml(STATE_PATH)?.unwrap_or_default();
        node.join = self.read_toml::<JoinContext>(JOIN_PATH)?;
        Ok(node)
    }
}

impl StateRepository for FileStateRepository {
    fn load(&self) -> Result<NodeConfig, String> {
        // root でない利用者の moyai status はロックを開けないので、そのまま読む
        let _lock = self.fs.lock(STATE_LOCK).ok();
        self.read_all()
    }

    fn update(&self, f: &mut dyn FnMut(&mut NodeConfig)) -> Result<(), String> {
        let _lock = self.fs.lock(STATE_LOCK).map_err(|e| error(STATE_LOCK, e))?;
        let before = self.read_all()?;
        let mut after = before.clone();
        f(&mut after);
        if after.join != before.join {
            match &after.join {
                Some(join) => self.write_toml(JOIN_PATH, join)?,
                None => self.fs.remove(JOIN_PATH).map_err(|e| error(JOIN_PATH, e))?,
            }
        }
        // state.toml は、中身が変わったときだけ書く
        let mut stripped = before;
        stripped.join = None;
        after.join = None;
        if after != stripped {
            self.write_toml(STATE_PATH, &after)?;
        }
        Ok(())
    }

    fn apply_lock(&self) -> Result<Box<dyn Any>, String> {
        let lock = self.fs.lock(APPLY_LOCK).map_err(|e| error(APPLY_LOCK, e))?;
        Ok(Box::new(lock))
    }

    fn read_config_file(&self, path: Option<&str>, base: Option<&PoolConfig>) -> Result<PoolConfig, String> {
        let path = path.unwrap_or(CONFIG_PATH);
        let text = self
            .fs
            .read(path)
            .map_err(|e| error(path, e))?
            .ok_or_else(|| format!("設定ファイル {path} がありません"))?;
        config_file::parse(&text, base).map_err(|e| format!("設定ファイル {path} を読めません：{e}"))
    }

    fn write_config_file(
        &self,
        config: &PoolConfig,
        previous: Option<&PoolConfig>,
        now: DateTime<Local>,
    ) -> Result<(), String> {
        let old = self.fs.read(CONFIG_PATH).map_err(|e| error(CONFIG_PATH, e))?;
        let new = config_file::render(config)?;
        if let Some(old) = &old {
            let unapplied = match previous {
                Some(previous) => {
                    let parsed = config_file::parse(old, None).ok();
                    let same = |c: &PoolConfig| parsed.as_ref().is_some_and(|p| p.same_content(c));
                    !same(previous) && !same(config)
                }
                // 前の確定した設定が無ければ、手で書いたもの。書き方やコメントも失わないようにする
                None => *old != new,
            };
            // 適用していない手での書き換えは、削除せずに残す
            if unapplied {
                let copy = format!("{CONFIG_PATH}.unapplied-{}", now.format("%Y%m%d-%H%M%S"));
                self.fs.write(&copy, old.as_bytes()).map_err(|e| error(&copy, e))?;
            }
        }
        self.fs.write(CONFIG_PATH, new.as_bytes()).map_err(|e| error(CONFIG_PATH, e))
    }
}
