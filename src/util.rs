//! 通用工具：自然排序（对齐 Python `natural_key`）、递归文件扫描、时间字符串。
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

/// 自然排序：把字符串切成「文本块 / 数字块」交替的序列，数字块按数值比较。
/// 与 Python `re.split(r"(\d+)", name)` + `int(t)` 的行为一致：
/// 例如 "发票2" < "发票10"，"A02" 与 "A2" 数值相等（再按原串兜底比较）。
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let ta = tokens(a);
    let tb = tokens(b);
    let n = ta.len().min(tb.len());
    for i in 0..n {
        let (x, y) = (&ta[i], &tb[i]);
        let c = if i % 2 == 1 {
            // 数字块：忽略前导零后比较长度，再按字典序（等价于按整数比较）
            let xt = x.trim_start_matches('0');
            let yt = y.trim_start_matches('0');
            xt.len().cmp(&yt.len()).then_with(|| xt.cmp(yt))
        } else {
            x.cmp(y)
        };
        if c != Ordering::Equal {
            return c;
        }
    }
    ta.len().cmp(&tb.len()).then_with(|| a.cmp(b))
}

/// 切分成 [文本, 数字, 文本, 数字, ..., 文本]；文本转小写，数字保留原样。
fn tokens(s: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![String::new()];
    for ch in s.chars() {
        let is_digit = ch.is_ascii_digit();
        let last_is_num = out.len() % 2 == 0;
        if is_digit != last_is_num {
            out.push(String::new());
        }
        let last = out.last_mut().expect("non-empty");
        if is_digit {
            last.push(ch);
        } else {
            last.extend(ch.to_lowercase());
        }
    }
    if out.len() % 2 == 0 {
        out.push(String::new());
    }
    out
}

/// 递归扫描目录下扩展名匹配的文件（扩展名以 `.` 开头、小写，大小写不敏感），
/// 按文件名自然排序（相同时按完整路径兜底，保证顺序稳定）。
pub fn find_files(dir: &Path, exts: &[&str]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if !dir.is_dir() {
        return out;
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                let lower = name.to_lowercase();
                if exts.iter().any(|x| lower.ends_with(x)) {
                    out.push(p);
                }
            }
        }
    }
    out.sort_by(|a, b| {
        let an = a.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let bn = b.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        natural_cmp(&an, &bn).then_with(|| a.cmp(b))
    });
    out
}

/// 本地时间 `YYYYMMDD_HHMMSS`（用于输出文件时间戳）。
pub fn now_compact() -> String {
    chrono::Local::now().format("%Y%m%d_%H%M%S").to_string()
}

/// 本地时间 `HH:MM:SS`（用于日志行前缀）。
pub fn now_hms() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["发票10.pdf", "发票2.pdf", "发票1.pdf", "A02.pdf", "A2.pdf"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["A02.pdf", "A2.pdf", "发票1.pdf", "发票2.pdf", "发票10.pdf"]);
        assert_eq!(natural_cmp("a2", "a10"), Ordering::Less);
        assert_eq!(natural_cmp("a2", "a2b"), Ordering::Less);
        assert_eq!(natural_cmp("a", "B"), Ordering::Less); // 大小写不敏感：a < b
        assert_eq!(natural_cmp("B", "a"), Ordering::Greater);
    }

    #[test]
    fn tokens_match_python_split() {
        assert_eq!(tokens("a2b"), vec!["a", "2", "b"]);
        assert_eq!(tokens("123"), vec!["", "123", ""]);
        assert_eq!(tokens(""), vec![""]);
    }
}
