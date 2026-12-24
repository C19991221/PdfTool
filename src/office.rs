//! PDF ↔ Word/Excel 互转。
//!
//! 通过 Python 后端（`backend/office_backend.py`）复用原版 office_engine 的实现：
//! pdf2docx 版面还原、RapidOCR 扫描件识别、find_tables 表格提取、win32com Office 导出。
//! 协议为 JSON Lines（见 docs/module-contracts.md §3）：Rust 向子进程 stdin 写一行请求，
//! 子进程 stdout 逐行返回 log / progress / done / failed 事件。
//!
//! 后端定位顺序（见 `resolve_backends`）：
//! 1. 环境变量 `PDFTOOL_OFFICE_BACKEND`（.exe → 直接运行；.py → 用 Python 运行）；
//! 2. exe 同目录 `backend\\office_backend.exe`；
//! 3. 开发期（运行时从当前目录或 Cargo 项目根查找 `backend/office_backend.py`），Python 依次为
//!    `PDFTOOL_PYTHON` → exe 同目录 `backend\\python\\python.exe` → `python` → `py -3`。

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// 未找到任何可用后端时的错误文本（契约要求逐字一致）。
const NO_BACKEND_MSG: &str =
    "未找到 Office 后端（需要 backend\\office_backend.exe 或可用的 Python 环境）";

/// Windows CreateProcess 的 CREATE_NO_WINDOW 标志：子进程不弹黑框。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 转换类型，顺序与 UI 的 OFFICE_TYPES 一致。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OfficeKind {
    PdfToWord,
    PdfToExcel,
    WordToPdf,
    ExcelToPdf,
}

impl OfficeKind {
    /// 0..3 对应 OFFICE_TYPES 顺序；越界 → PdfToWord（同原版取默认项）。
    pub fn from_index(i: usize) -> Self {
        match i {
            1 => OfficeKind::PdfToExcel,
            2 => OfficeKind::WordToPdf,
            3 => OfficeKind::ExcelToPdf,
            _ => OfficeKind::PdfToWord,
        }
    }

    /// 后端协议里的 kind 字符串。
    pub fn key(self) -> &'static str {
        match self {
            OfficeKind::PdfToWord => "pdf2word",
            OfficeKind::PdfToExcel => "pdf2excel",
            OfficeKind::WordToPdf => "word2pdf",
            OfficeKind::ExcelToPdf => "excel2pdf",
        }
    }

    /// 输入 PDF、输出 Office 文档（pdf2word / pdf2excel）。
    pub fn is_pdf_out(self) -> bool {
        matches!(self, OfficeKind::PdfToWord | OfficeKind::PdfToExcel)
    }

    /// UI 下拉框显示名（OFFICE_TYPES[i][0]）。
    pub fn label(self) -> &'static str {
        match self {
            OfficeKind::PdfToWord => "PDF → Word（版面还原）",
            OfficeKind::PdfToExcel => "PDF → Excel（表格提取）",
            OfficeKind::WordToPdf => "Word → PDF",
            OfficeKind::ExcelToPdf => "Excel → PDF",
        }
    }
}

/// 一次批量转换的结果。
#[derive(Clone, Debug)]
pub struct OfficeOutcome {
    /// 成功文件数（done.ok）。
    pub ok: usize,
    /// 模式说明：版面还原 / OCR 识别 / 表格+文本 / Office 导出 / 已取消。
    pub mode: String,
    /// 是否因用户取消而提前结束。
    pub cancelled: bool,
}

/// 递归找 Word(.docx/.doc) 或 Excel(.xlsx/.xls) 文件，自然排序。
///
/// pdf2word / pdf2excel 的输入是 PDF，此时返回目录下的 PDF 文件
/// （对应原版 UI 用 `pdf_engine.find_pdfs` 收集输入的行为）。
pub fn find_office_files(dir: &Path, kind: OfficeKind) -> Vec<PathBuf> {
    match kind {
        OfficeKind::WordToPdf => crate::util::find_files(dir, &[".docx", ".doc"]),
        OfficeKind::ExcelToPdf => crate::util::find_files(dir, &[".xlsx", ".xls"]),
        OfficeKind::PdfToWord | OfficeKind::PdfToExcel => crate::util::find_files(dir, &[".pdf"]),
    }
}

// ===========================================================================
// 后端定位
// ===========================================================================

#[derive(Clone, Debug)]
enum Backend {
    /// 直接运行的可执行文件（PyInstaller 产物 / 用户指定 .exe）。
    Exe(PathBuf),
    /// 用 Python 解释器运行 .py 脚本。
    Python {
        program: PathBuf,
        pre_args: Vec<String>,
        script: PathBuf,
    },
}

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
}

/// 在 PATH 里找可执行文件（Windows 下补 .exe/.cmd/.bat 后缀）。
fn path_has_program(name: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    let exts: &[&str] = if cfg!(windows) {
        &["exe", "cmd", "bat", "com"]
    } else {
        &[""]
    };
    for dir in std::env::split_paths(&paths) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if cfg!(windows) {
            if dir.join(format!("{name}.exe")).is_file() {
                return true;
            }
            for ext in exts {
                if dir.join(format!("{name}.{ext}")).is_file() {
                    return true;
                }
            }
        } else if dir.join(name).is_file() {
            return true;
        }
    }
    false
}

/// 候选 Python 解释器（按契约顺序）。
fn python_candidates() -> Vec<(PathBuf, Vec<String>)> {
    let mut out: Vec<(PathBuf, Vec<String>)> = Vec::new();

    // 1) 环境变量 PDFTOOL_PYTHON
    if let Some(v) = std::env::var_os("PDFTOOL_PYTHON") {
        let s = v.to_string_lossy().trim().to_string();
        if !s.is_empty() {
            let p = PathBuf::from(&s);
            if p.is_file() {
                out.push((p, Vec::new()));
            }
        }
    }

    // 2) exe 同目录 backend\python\python.exe
    if let Some(d) = exe_dir() {
        let p = d.join("backend").join("python").join("python.exe");
        if p.is_file() {
            out.push((p, Vec::new()));
        }
    }

    // 3) PATH 上的 python
    if path_has_program("python") {
        out.push((PathBuf::from("python"), Vec::new()));
    }

    // 4) py -3（Windows Python Launcher）
    if cfg!(windows) && path_has_program("py") {
        out.push((PathBuf::from("py"), vec!["-3".to_string()]));
    }

    out
}

/// 按契约顺序解析出所有候选后端（第一个能正常跑出结果的会被采用）。
fn resolve_backends() -> Vec<Backend> {
    let mut out: Vec<Backend> = Vec::new();

    // 1) 环境变量 PDFTOOL_OFFICE_BACKEND（显式指定；存在时不再回退其它位置）
    if let Some(v) = std::env::var_os("PDFTOOL_OFFICE_BACKEND") {
        let s = v.to_string_lossy().trim().to_string();
        if !s.is_empty() {
            let p = PathBuf::from(&s);
            if p.is_file() {
                let is_py = p
                    .extension()
                    .map(|e| e.eq_ignore_ascii_case("py"))
                    .unwrap_or(false);
                if is_py {
                    for (program, pre_args) in python_candidates() {
                        out.push(Backend::Python {
                            program,
                            pre_args,
                            script: p.clone(),
                        });
                    }
                } else {
                    out.push(Backend::Exe(p));
                }
                return out;
            }
        }
    }

    // 2) exe 同目录 backend\office_backend.exe
    if let Some(d) = exe_dir() {
        let p = d.join("backend").join("office_backend.exe");
        if p.is_file() {
            out.push(Backend::Exe(p));
            return out;
        }
    }

    // 3) 开发期：运行时从当前目录或 Cargo 项目根查找 backend/office_backend.py。
    //    这里不使用 env!("CARGO_MANIFEST_DIR")，否则会把编译机的绝对路径写进发布 exe。
    let mut dev_candidates: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        dev_candidates.push(cwd.join("backend").join("office_backend.py"));
    }
    if let Some(d) = exe_dir() {
        for anc in d.ancestors() {
            if anc.join("Cargo.toml").is_file() {
                dev_candidates.push(anc.join("backend").join("office_backend.py"));
                break;
            }
        }
    }
    for dev in dev_candidates {
        if dev.is_file() {
            for (program, pre_args) in python_candidates() {
                out.push(Backend::Python {
                    program,
                    pre_args,
                    script: dev.clone(),
                });
            }
            break;
        }
    }

    out
}

/// 后端是否可用（UI 预检用）。只做定位，不启动进程。
pub fn backend_available() -> bool {
    !resolve_backends().is_empty()
}

// ===========================================================================
// 运行
// ===========================================================================

fn unique_cancel_path() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "pdftool_cancel_{}_{}_{}.flag",
        std::process::id(),
        nanos,
        n
    ))
}

fn tail_chars(s: &str, n: usize) -> String {
    let total = s.chars().count();
    if total <= n {
        s.to_string()
    } else {
        s.chars().skip(total - n).collect()
    }
}

struct RunErr {
    msg: String,
    /// true = 该候选后端根本没跑起来（无任何协议事件），可尝试下一个候选。
    retry: bool,
}

fn build_command(b: &Backend) -> Command {
    match b {
        Backend::Exe(p) => Command::new(p),
        Backend::Python {
            program,
            pre_args,
            script,
        } => {
            let mut c = Command::new(program);
            c.args(pre_args).arg("-u").arg(script);
            c
        }
    }
}

fn run_backend(
    b: &Backend,
    req_line: &str,
    cancel_file: &Path,
    cancel: &AtomicBool,
    log: &mut dyn FnMut(String),
    progress: &mut dyn FnMut(i32, String),
) -> Result<OfficeOutcome, RunErr> {
    let mut cmd = build_command(b);
    cmd.env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Err(RunErr {
                msg: format!("无法启动 Office 后端：{e}"),
                retry: true,
            })
        }
    };

    // 写入一行请求 JSON 后关闭 stdin。
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(req_line.as_bytes());
        let _ = stdin.write_all(b"\n");
        let _ = stdin.flush();
        // stdin 在此 drop → 关闭管道
    }

    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(RunErr {
            msg: "无法读取 Office 后端 stdout".to_string(),
            retry: true,
        });
    };
    let Some(stderr) = child.stderr.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(RunErr {
            msg: "无法读取 Office 后端 stderr".to_string(),
            retry: true,
        });
    };

    // stdout 独立线程按行读取 → mpsc（避免子进程写满管道阻塞）。
    let (tx, rx) = mpsc::channel::<String>();
    let out_thread = std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut buf: Vec<u8> = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) => break,
                Ok(_) => {
                    let s = String::from_utf8_lossy(&buf);
                    let s = s.trim_end_matches(['\r', '\n']).to_string();
                    if s.is_empty() {
                        continue;
                    }
                    if tx.send(s).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    // stderr 也独立线程读到底（诊断信息 / traceback）。
    let stderr_buf = Arc::new(Mutex::new(String::new()));
    let sb = Arc::clone(&stderr_buf);
    let err_thread = std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut buf: Vec<u8> = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        if let Ok(mut g) = sb.lock() {
            *g = String::from_utf8_lossy(&buf).to_string();
        }
    });

    let mut final_done: Option<OfficeOutcome> = None;
    let mut final_failed: Option<String> = None;
    let mut emitted = false;
    let mut cancel_created = false;

    loop {
        // 用户取消：首次为真时创建 cancel_file（空文件）；之后后端靠 os.path.exists 感知。
        if cancel.load(Ordering::Relaxed) && !cancel_created {
            let _ = std::fs::write(cancel_file, b"");
            cancel_created = true;
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(line) => {
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    // stdout 上非协议行：忽略（正常情况下不应出现）。
                    continue;
                };
                match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
                    "log" => {
                        if let Some(t) = v.get("text").and_then(|x| x.as_str()) {
                            emitted = true;
                            log(t.to_string());
                        }
                    }
                    "progress" => {
                        let pct = v
                            .get("pct")
                            .and_then(|x| x.as_i64())
                            .unwrap_or(0)
                            .clamp(0, 100) as i32;
                        let text = v
                            .get("text")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string();
                        emitted = true;
                        progress(pct, text);
                    }
                    "done" => {
                        emitted = true;
                        let ok = v.get("ok").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
                        let mode = v
                            .get("mode")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string();
                        let cancelled = v
                            .get("cancelled")
                            .and_then(|x| x.as_bool())
                            .unwrap_or(false);
                        final_done = Some(OfficeOutcome {
                            ok,
                            mode,
                            cancelled,
                        });
                        break;
                    }
                    "failed" => {
                        emitted = true;
                        let msg = v
                            .get("message")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string();
                        final_failed = Some(if msg.trim().is_empty() {
                            "Office 后端返回 failed（无错误信息）".to_string()
                        } else {
                            msg
                        });
                        break;
                    }
                    _ => {
                        // 未知事件类型：忽略，保持前向兼容。
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    // 等子进程退出并回收读取线程（stdout 线程会一直读到 EOF）。
    let status = child.wait();
    let _ = out_thread.join();
    let _ = err_thread.join();
    let stderr_text = stderr_buf.lock().map(|g| g.clone()).unwrap_or_default();
    let _ = std::fs::remove_file(cancel_file);

    if let Some(outcome) = final_done {
        return Ok(outcome);
    }
    if let Some(msg) = final_failed {
        return Err(RunErr {
            msg,
            retry: false,
        });
    }

    // 提前退出且没有 done/failed。
    let status_desc = match &status {
        Ok(st) => match st.code() {
            Some(c) => format!("退出码 {c}"),
            None => "被终止".to_string(),
        },
        Err(e) => format!("等待进程失败：{e}"),
    };
    let stderr_trim = stderr_text.trim();
    let mut msg = if emitted {
        format!("Office 后端异常退出，未返回 done/failed（{status_desc}）")
    } else {
        format!("Office 后端未产生任何输出（{status_desc}）")
    };
    if !stderr_trim.is_empty() {
        msg.push_str("：\n");
        msg.push_str(&tail_chars(stderr_trim, 1500));
    }
    Err(RunErr {
        msg,
        retry: !emitted,
    })
}

/// 启动后端跑一批文件。log 收到不带时间戳的日志行；progress 收到 (pct, 状态文本)。
/// Err = worker 级失败（UI 显示「处理失败」对话框）。
pub fn run_office_batch(
    files: &[PathBuf],
    out_dir: &Path,
    kind: OfficeKind,
    use_ocr: bool,
    cancel: &AtomicBool,
    log: &mut dyn FnMut(String),
    progress: &mut dyn FnMut(i32, String),
) -> Result<OfficeOutcome, String> {
    let backends = resolve_backends();
    if backends.is_empty() {
        return Err(NO_BACKEND_MSG.to_string());
    }

    let cancel_file = unique_cancel_path();
    let _ = std::fs::remove_file(&cancel_file);

    let req = serde_json::json!({
        "kind": kind.key(),
        "files": files.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>(),
        "out_dir": out_dir.to_string_lossy(),
        "use_ocr": use_ocr,
        "cancel_file": cancel_file.to_string_lossy(),
    });
    let req_line = serde_json::to_string(&req)
        .map_err(|e| format!("构造 Office 后端请求失败：{e}"))?;

    let mut last_err: Option<String> = None;
    for (i, b) in backends.iter().enumerate() {
        match run_backend(b, &req_line, &cancel_file, cancel, &mut *log, &mut *progress) {
            Ok(outcome) => {
                let _ = std::fs::remove_file(&cancel_file);
                return Ok(outcome);
            }
            Err(e) => {
                let has_next = i + 1 < backends.len();
                if e.retry && has_next {
                    last_err = Some(e.msg);
                    continue;
                }
                let _ = std::fs::remove_file(&cancel_file);
                return Err(e.msg);
            }
        }
    }
    let _ = std::fs::remove_file(&cancel_file);
    Err(last_err.unwrap_or_else(|| NO_BACKEND_MSG.to_string()))
}
