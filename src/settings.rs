//! 设置持久化：Windows 注册表 `HKCU\Software\KAIP\Pdf2Img`（与原版 Python 完全共享）。
//! 所有值均以 REG_SZ 字符串保存（与原版 `winreg.SetValueEx(..., REG_SZ, str(value))` 一致）。
use std::collections::HashMap;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
use winreg::RegKey;

pub const APP_KEY: &str = r"Software\KAIP\Pdf2Img";

/// 关键字裁剪规则：文件名（stem）包含 keyword 时，保留页面高度 top%–bottom% 的垂直带。
#[derive(Clone, Debug, PartialEq)]
pub struct CropRule {
    pub keyword: String,
    pub top: i32,
    pub bottom: i32,
}

pub struct Settings {
    mem: HashMap<String, String>,
    available: bool,
}

impl Settings {
    pub fn new() -> Self {
        Self { mem: HashMap::new(), available: true }
    }

    fn open(readonly: bool) -> Option<RegKey> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        if readonly {
            hkcu.open_subkey_with_flags(APP_KEY, KEY_READ).ok()
        } else {
            hkcu.create_subkey(APP_KEY).map(|(k, _)| k).ok()
        }
    }

    /// 读取字符串值；注册表不可用或没有该值时回退到内存表。
    pub fn get(&self, name: &str) -> Option<String> {
        if self.available {
            if let Some(key) = Self::open(true) {
                if let Ok(v) = key.get_value::<String, _>(name) {
                    return Some(v);
                }
            }
        }
        self.mem.get(name).cloned()
    }

    pub fn set(&mut self, name: &str, value: &str) {
        if self.available {
            match Self::open(false) {
                Some(key) => {
                    if key.set_value(name, &value.to_string()).is_err() {
                        self.available = false;
                    }
                }
                None => self.available = false,
            }
        }
        self.mem.insert(name.to_string(), value.to_string());
    }

    /// 等价 Python `get_str`：空串回退默认值。
    pub fn get_str(&self, name: &str, default: &str) -> String {
        match self.get(name) {
            Some(v) if !v.is_empty() => v,
            _ => default.to_string(),
        }
    }

    pub fn get_int(&self, name: &str, default: i64) -> i64 {
        self.get(name).and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(default)
    }

    pub fn get_bool(&self, name: &str, default: bool) -> bool {
        self.get_int(name, if default { 1 } else { 0 }) != 0
    }

    /// 读取全部关键字裁剪规则（按 kw_name_0..kw_name_{count-1} 顺序；空关键字跳过）。
    pub fn load_rules(&self) -> Vec<CropRule> {
        let mut rules = Vec::new();
        let count = self.get_int("kw_name_count", 0).max(0);
        for i in 0..count {
            let keyword = self.get_str(&format!("kw_name_{i}"), "").trim().to_string();
            if keyword.is_empty() {
                continue;
            }
            let top = self.get_int(&format!("kw_top_{i}"), 0) as i32;
            let bottom = self.get_int(&format!("kw_bottom_{i}"), 100) as i32;
            rules.push(CropRule { keyword, top, bottom });
        }
        rules
    }

    /// 写入全部规则，并清理多余的历史条目（对齐原版 save_rules）。
    pub fn save_rules(&mut self, rules: &[CropRule]) {
        if self.available {
            if let Some(key) = Self::open(false) {
                let old_count: i64 = key
                    .get_value::<String, _>("kw_name_count")
                    .ok()
                    .and_then(|s| s.trim().parse::<i64>().ok())
                    .unwrap_or(0);
                let new_count = rules.len() as i64;
                let mut failed = false;
                if key.set_value("kw_name_count", &new_count.to_string()).is_err() {
                    failed = true;
                }
                for (i, r) in rules.iter().enumerate() {
                    let _ = key.set_value(&format!("kw_name_{i}"), &r.keyword);
                    let _ = key.set_value(&format!("kw_top_{i}"), &r.top.to_string());
                    let _ = key.set_value(&format!("kw_bottom_{i}"), &r.bottom.to_string());
                }
                for i in new_count..old_count {
                    let _ = key.delete_value(format!("kw_name_{i}"));
                    let _ = key.delete_value(format!("kw_top_{i}"));
                    let _ = key.delete_value(format!("kw_bottom_{i}"));
                }
                if failed {
                    self.available = false;
                }
            } else {
                self.available = false;
            }
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::new()
    }
}
