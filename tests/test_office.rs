//! Office 后端集成测试（通过 Python 跑 backend/office_backend.py）。
//!
//! 运行：
//!   $env:PDFTOOL_PYTHON = "C:\path\to\.venv\Scripts\python.exe"
//!   cargo test --release --test test_office -- --nocapture
//!
//! 样例来自 tests/fixtures（合成数据）；测试产物写到系统临时目录的 pdftool-rs-tests\office 下，
//! 可用 PDFTOOL_TEST_TMP 覆盖。
//! 依赖本机 Word/Excel COM 的用例在 COM 不可用时会打印实际错误并跳过。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::thread;
use std::time::{Duration, Instant};

use pdftool::office::{
    backend_available, find_office_files, run_office_batch, OfficeKind, OfficeOutcome,
};

/// 仓库内自带的本地虚拟环境（可选）；优先使用 PDFTOOL_PYTHON。
fn local_python() -> Option<PathBuf> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".venv")
        .join("Scripts")
        .join("python.exe");
    p.is_file().then_some(p)
}

fn tmp_root() -> PathBuf {
    std::env::var_os("PDFTOOL_TEST_TMP")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("pdftool-rs-tests"))
        .join("office")
}

/// 所有用例串行执行（COM / OCR 都是重资源；也避免 env 并发读写）。
static SERIAL: Mutex<()> = Mutex::new(());
static INIT: Once = Once::new();

fn setup() -> MutexGuard<'static, ()> {
    let g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    INIT.call_once(|| {
        if std::env::var_os("PDFTOOL_PYTHON").is_none() {
            if let Some(p) = local_python() {
                std::env::set_var("PDFTOOL_PYTHON", p);
            }
        }
    });
    g
}

fn python_exe() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("PDFTOOL_PYTHON") {
        let p = PathBuf::from(v);
        if p.is_file() {
            return Some(p);
        }
    }
    local_python()
}

/// 用测试 Python 跑一段校验脚本（argv[1..] 传路径）。
fn py(script: &str, args: &[&str]) -> String {
    let exe = python_exe().expect("找不到测试 Python（请设置 PDFTOOL_PYTHON）");
    let mut cmd = Command::new(&exe);
    cmd.arg("-c").arg(script).args(args);
    cmd.env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().expect("无法启动 Python 校验脚本");
    assert!(
        out.status.success(),
        "python 校验失败：\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn tmp_dir(name: &str) -> PathBuf {
    let p = tmp_root().join(name);
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

fn sample(parts: &[&str]) -> Option<PathBuf> {
    let base = std::env::var_os("PDFTOOL_TEST_FIXTURES")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests")
                .join("fixtures")
        });
    let mut p = base;
    for x in parts {
        p.push(x);
    }
    if p.is_file() {
        Some(p)
    } else {
        eprintln!("[skip] 样本不存在：{}", p.display());
        None
    }
}

fn backend_ready() -> bool {
    if backend_available() {
        true
    } else {
        eprintln!("[skip] Office 后端不可用（未设置 PDFTOOL_PYTHON 且找不到后端）");
        false
    }
}

fn run(
    files: &[PathBuf],
    out: &Path,
    kind: OfficeKind,
    use_ocr: bool,
    cancel: &AtomicBool,
) -> (Result<OfficeOutcome, String>, Vec<String>, Vec<(i32, String)>) {
    let mut logs: Vec<String> = Vec::new();
    let mut progress: Vec<(i32, String)> = Vec::new();
    let res = run_office_batch(
        files,
        out,
        kind,
        use_ocr,
        cancel,
        &mut |l| logs.push(l),
        &mut |p, t| progress.push((p, t)),
    );
    (res, logs, progress)
}

const DOCX_MAKE: &str = r#"
import sys
from docx import Document
d = Document()
d.add_heading("Test Invoice", 0)
d.add_paragraph("Invoice No. 2026-001  Amount 123.45")
d.add_paragraph("Item Price Apple 10.00")
d.save(sys.argv[1])
"#;

const XLSX_MAKE: &str = r#"
import sys
from openpyxl import Workbook
wb = Workbook()
ws = wb.active
ws.append(["Item", "Price"])
ws.append(["Apple", 10.0])
wb.save(sys.argv[1])
"#;

const DOCX_TEXT: &str = r#"
import sys
from docx import Document
d = Document(sys.argv[1])
parts = [p.text for p in d.paragraphs]
for t in d.tables:
    for row in t.rows:
        for c in row.cells:
            parts.append(c.text)
text = "\n".join(parts)
print("CHARS:" + str(len(text)))
print(text[:500].replace("\n", " | "))
"#;

const XLSX_TEXT: &str = r#"
import sys, openpyxl
wb = openpyxl.load_workbook(sys.argv[1], read_only=True)
print("SHEETS:" + ",".join(wb.sheetnames))
ws = wb[wb.sheetnames[0]]
print("ROWS:" + str(ws.max_row))
for r in ws.iter_rows(min_row=1, max_row=min(ws.max_row, 4), values_only=True):
    print("ROW:" + " | ".join("" if c is None else str(c) for c in r))
wb.close()
"#;

/// COM 不可用（缺 pywin32 / 未装 Office）时返回 true，测试打印实际错误后跳过。
fn com_unavailable(err: &str) -> bool {
    let e = err.to_lowercase();
    ["pywin32", "invalid class string", "co_e_classstring", "未安装", "class not registered"]
        .iter()
        .any(|k| e.contains(k))
}

#[test]
fn kind_contract() {
    let _g = setup();
    assert_eq!(OfficeKind::from_index(0), OfficeKind::PdfToWord);
    assert_eq!(OfficeKind::from_index(1), OfficeKind::PdfToExcel);
    assert_eq!(OfficeKind::from_index(2), OfficeKind::WordToPdf);
    assert_eq!(OfficeKind::from_index(3), OfficeKind::ExcelToPdf);
    assert_eq!(OfficeKind::from_index(4), OfficeKind::PdfToWord);
    assert_eq!(OfficeKind::from_index(999), OfficeKind::PdfToWord);

    assert_eq!(OfficeKind::PdfToWord.key(), "pdf2word");
    assert_eq!(OfficeKind::PdfToExcel.key(), "pdf2excel");
    assert_eq!(OfficeKind::WordToPdf.key(), "word2pdf");
    assert_eq!(OfficeKind::ExcelToPdf.key(), "excel2pdf");

    assert!(OfficeKind::PdfToWord.is_pdf_out());
    assert!(OfficeKind::PdfToExcel.is_pdf_out());
    assert!(!OfficeKind::WordToPdf.is_pdf_out());
    assert!(!OfficeKind::ExcelToPdf.is_pdf_out());

    assert_eq!(OfficeKind::PdfToWord.label(), "PDF → Word（版面还原）");
    assert_eq!(OfficeKind::PdfToExcel.label(), "PDF → Excel（表格提取）");
    assert_eq!(OfficeKind::WordToPdf.label(), "Word → PDF");
    assert_eq!(OfficeKind::ExcelToPdf.label(), "Excel → PDF");
}

#[test]
fn find_office_files_filters_and_sorts_naturally() {
    let _g = setup();
    let dir = tmp_dir("find_files");
    let sub = dir.join("sub");
    fs::create_dir_all(&sub).unwrap();
    for name in [
        "发票10.docx",
        "发票2.docx",
        "发票1.docx",
        "a.DOC",
        "note.txt",
        "b.xlsx",
        "c.XLS",
        "readme.pdf",
    ] {
        fs::write(dir.join(name), b"x").unwrap();
    }
    fs::write(sub.join("d.docx"), b"x").unwrap();
    fs::write(sub.join("e.xlsx"), b"x").unwrap();

    let names = |v: Vec<PathBuf>| -> Vec<String> {
        v.iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect()
    };

    // Word: .docx/.doc（大小写不敏感），递归，自然排序。
    let w = names(find_office_files(&dir, OfficeKind::WordToPdf));
    assert_eq!(w, vec!["a.DOC", "d.docx", "发票1.docx", "发票2.docx", "发票10.docx"]);

    // Excel: .xlsx/.xls，递归，自然排序。
    let x = names(find_office_files(&dir, OfficeKind::ExcelToPdf));
    assert_eq!(x, vec!["b.xlsx", "c.XLS", "e.xlsx"]);

    // pdf 类转换的输入是 PDF（对应原版 UI 用 find_pdfs 收集输入）。
    let p = names(find_office_files(&dir, OfficeKind::PdfToWord));
    assert_eq!(p, vec!["readme.pdf"]);
    let p2 = names(find_office_files(&dir, OfficeKind::PdfToExcel));
    assert_eq!(p2, vec!["readme.pdf"]);
}

#[test]
fn backend_is_available_with_venv_python() {
    let _g = setup();
    assert!(
        backend_available(),
        "设置 PDFTOOL_PYTHON 后 backend_available() 应为 true"
    );
}

#[test]
fn pdf2word_layout_multipage() {
    let _g = setup();
    if !backend_ready() {
        return;
    }
    let Some(src) = sample(&["multipage", "发票合集_2026.pdf"]) else {
        return;
    };
    let dir = tmp_dir("pdf2word_layout");
    let out = dir.join("out");
    let cancel = AtomicBool::new(false);
    let (res, logs, progress) = run(&[src], &out, OfficeKind::PdfToWord, false, &cancel);
    let o = res.expect("pdf2word 版面还原应成功");

    assert_eq!(o.ok, 1);
    assert_eq!(o.mode, "版面还原");
    assert!(!o.cancelled);
    assert_eq!(logs.len(), 3, "logs={logs:?}");
    assert_eq!(logs[0], "▸ 转换 发票合集_2026.pdf → Word");
    assert_eq!(logs[1], "  ✔ 完成 → 发票合集_2026.docx（版面还原）");
    assert!(logs[2].starts_with("✅ 转换结束：1/1 个文件，耗时 "), "logs[2]={}", logs[2]);
    assert!(logs[2].ends_with(" 秒"));
    assert!(progress.is_empty(), "版面还原模式不产生页级进度（同原版）");

    let docx = out.join("发票合集_2026.docx");
    assert!(docx.is_file(), "未生成 {}", docx.display());
    assert!(fs::metadata(&docx).unwrap().len() > 10_000);
    let text = py(DOCX_TEXT, &[docx.to_str().unwrap()]);
    assert!(text.contains("电子发票"), "docx 内容异常：{text}");
    assert!(text.contains("CHARS:"), "{text}");
}

#[test]
fn pdf2word_ocr_auto_and_forced() {
    let _g = setup();
    if !backend_ready() {
        return;
    }
    let Some(scan) = sample(&["in", "scan.pdf"]) else {
        return;
    };
    let Some(textpdf) = sample(&["in", "text.pdf"]) else {
        return;
    };

    // 1) 无文字层 → 自动 OCR（use_ocr=false 也走 OCR）。
    let dir = tmp_dir("pdf2word_ocr");
    let out = dir.join("out");
    let cancel = AtomicBool::new(false);
    let (res, logs, progress) = run(&[scan], &out, OfficeKind::PdfToWord, false, &cancel);
    let o = res.expect("scan.pdf OCR 应成功");
    assert_eq!(o.ok, 1);
    assert_eq!(o.mode, "OCR 识别");
    assert!(!o.cancelled);
    assert_eq!(logs[0], "▸ 转换 scan.pdf → Word");
    assert_eq!(logs[1], "  ✔ 完成 → scan.docx（OCR 识别）");
    assert!(logs[2].starts_with("✅ 转换结束：1/1 个文件，耗时 "));
    assert_eq!(
        progress,
        vec![(100, "1/1  scan.pdf  ·  第 1/1 页".to_string())]
    );
    let docx = out.join("scan.docx");
    assert!(docx.is_file());
    let text = py(DOCX_TEXT, &[docx.to_str().unwrap()]);
    assert!(text.contains("Invoice Total 888.88"), "OCR 文本异常：{text}");

    // 2) 有文字层但 use_ocr=true → 强制 OCR。
    let dir2 = tmp_dir("pdf2word_forced_ocr");
    let out2 = dir2.join("out");
    let cancel2 = AtomicBool::new(false);
    let (res2, logs2, progress2) = run(&[textpdf], &out2, OfficeKind::PdfToWord, true, &cancel2);
    let o2 = res2.expect("强制 OCR 应成功");
    assert_eq!(o2.ok, 1);
    assert_eq!(o2.mode, "OCR 识别");
    assert_eq!(logs2[1], "  ✔ 完成 → text.docx（OCR 识别）");
    assert_eq!(
        progress2,
        vec![(100, "1/1  text.pdf  ·  第 1/1 页".to_string())]
    );
    let docx2 = out2.join("text.docx");
    let text2 = py(DOCX_TEXT, &[docx2.to_str().unwrap()]);
    assert!(text2.contains("Invoice"), "强制 OCR 文本异常：{text2}");
}

#[test]
fn pdf2excel_text() {
    let _g = setup();
    if !backend_ready() {
        return;
    }
    let Some(src) = sample(&["in", "text.pdf"]) else {
        return;
    };
    let dir = tmp_dir("pdf2excel_text");
    let out = dir.join("out");
    let cancel = AtomicBool::new(false);
    let (res, logs, progress) = run(&[src], &out, OfficeKind::PdfToExcel, false, &cancel);
    let o = res.expect("pdf2excel text.pdf 应成功");
    assert_eq!(o.ok, 1);
    assert_eq!(o.mode, "表格+文本");
    assert!(!o.cancelled);
    assert_eq!(logs[0], "▸ 转换 text.pdf → Excel");
    assert_eq!(logs[1], "  ✔ 完成 → text.xlsx（表格+文本）");
    assert!(logs[2].starts_with("✅ 转换结束：1/1 个文件，耗时 "));
    assert_eq!(
        progress,
        vec![(100, "1/1  text.pdf  ·  第 1/1 页".to_string())]
    );

    let xlsx = out.join("text.xlsx");
    assert!(xlsx.is_file());
    let info = py(XLSX_TEXT, &[xlsx.to_str().unwrap()]);
    assert!(info.contains("SHEETS:第1页"), "sheet 名异常：{info}");
    assert!(info.contains("Invoice"), "单元格内容异常：{info}");
    assert!(info.contains("123.45"), "单元格内容异常：{info}");
}

#[test]
fn pdf2excel_multipage_progress_and_sheets() {
    let _g = setup();
    if !backend_ready() {
        return;
    }
    let Some(src) = sample(&["multipage", "发票合集_2026.pdf"]) else {
        return;
    };
    let dir = tmp_dir("pdf2excel_multi");
    let out = dir.join("out");
    let cancel = AtomicBool::new(false);
    let (res, logs, progress) = run(&[src], &out, OfficeKind::PdfToExcel, false, &cancel);
    let o = res.expect("pdf2excel multipage 应成功");
    assert_eq!(o.ok, 1);
    assert_eq!(o.mode, "表格+文本");
    assert!(!o.cancelled);
    assert_eq!(logs[0], "▸ 转换 发票合集_2026.pdf → Excel");
    assert_eq!(logs[1], "  ✔ 完成 → 发票合集_2026.xlsx（表格+文本）");
    assert!(logs[2].starts_with("✅ 转换结束：1/1 个文件，耗时 "));

    assert_eq!(progress.len(), 12, "每页一条进度：{progress:?}");
    assert_eq!(progress[0].0, 8);
    assert_eq!(progress[0].1, "1/1  发票合集_2026.pdf  ·  第 1/12 页");
    assert_eq!(progress[11].0, 100);
    assert_eq!(progress[11].1, "1/1  发票合集_2026.pdf  ·  第 12/12 页");
    for w in progress.windows(2) {
        assert!(w[1].0 >= w[0].0, "pct 应单调不减：{progress:?}");
    }
    assert_eq!(
        progress.iter().map(|x| x.0).collect::<Vec<_>>(),
        vec![8, 16, 25, 33, 41, 50, 58, 66, 75, 83, 91, 100]
    );

    let xlsx = out.join("发票合集_2026.xlsx");
    assert!(xlsx.is_file());
    let info = py(XLSX_TEXT, &[xlsx.to_str().unwrap()]);
    assert!(info.contains("第1页"), "{info}");
    assert!(info.contains("第12页"), "{info}");
    assert!(info.contains("电子发票"), "{info}");
}

#[test]
fn cancel_precreated_flag_pdf2word() {
    let _g = setup();
    if !backend_ready() {
        return;
    }
    let Some(src) = sample(&["multipage", "发票合集_2026.pdf"]) else {
        return;
    };
    let dir = tmp_dir("cancel_pre");
    let out = dir.join("out");
    // 调用前就置位 → Rust 立即创建 cancel_file → 后端循环入口感知 → 已取消。
    let cancel = AtomicBool::new(true);
    let (res, logs, progress) = run(&[src], &out, OfficeKind::PdfToWord, false, &cancel);
    let o = res.expect("取消应返回 Ok(done)");
    assert_eq!(o.ok, 0);
    assert_eq!(o.mode, "已取消");
    assert!(o.cancelled);
    assert_eq!(logs, vec!["⚠ 已取消任务".to_string()]);
    assert!(progress.is_empty());
    assert!(!out.join("发票合集_2026.docx").exists());
}

#[test]
fn cancel_mid_run_pdf2excel() {
    let _g = setup();
    if !backend_ready() {
        return;
    }
    let Some(src) = sample(&["multipage", "发票合集_2026.pdf"]) else {
        return;
    };
    let dir = tmp_dir("cancel_mid");
    let out = dir.join("out");
    let cancel = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(AtomicBool::new(false));
    let c2 = Arc::clone(&cancel);
    let s2 = Arc::clone(&seen);
    // 一看到第一条 progress 就置取消位（相当于用户在转换过程中点「取消」）。
    let watcher = thread::spawn(move || {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(120) {
            if s2.load(Ordering::SeqCst) {
                c2.store(true, Ordering::SeqCst);
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        c2.store(true, Ordering::SeqCst);
    });

    let mut logs: Vec<String> = Vec::new();
    let mut progress: Vec<(i32, String)> = Vec::new();
    let res = run_office_batch(
        &[src],
        &out,
        OfficeKind::PdfToExcel,
        false,
        &cancel,
        &mut |l| logs.push(l),
        &mut |p, t| {
            seen.store(true, Ordering::SeqCst);
            progress.push((p, t));
        },
    );
    watcher.join().unwrap();

    let o = res.expect("取消应返回 Ok(done)");
    assert!(o.cancelled, "应标记为已取消");
    assert_eq!(o.ok, 0);
    assert_eq!(o.mode, "已取消");
    assert_eq!(logs[0], "▸ 转换 发票合集_2026.pdf → Excel");
    assert_eq!(logs.last().unwrap(), "⚠ 已取消任务");
    assert!(!logs.iter().any(|l| l.starts_with("  ✔ 完成")), "logs={logs:?}");
    assert!(!logs.iter().any(|l| l.starts_with("✅ 转换结束")), "logs={logs:?}");
    assert!(!progress.is_empty(), "应在至少完成一页后才取消");
    assert!(progress.len() < 12, "应在全部 12 页完成前取消：{progress:?}");
    assert!(!out.join("发票合集_2026.xlsx").exists(), "取消后不应留下输出文件");
}

#[test]
fn pdf2excel_corrupt_file_logs_failure() {
    let _g = setup();
    if !backend_ready() {
        return;
    }
    let dir = tmp_dir("pdf2excel_bad");
    let bad = dir.join("bad.pdf");
    fs::write(&bad, b"this is not a pdf").unwrap();
    let out = dir.join("out");
    let cancel = AtomicBool::new(false);
    let (res, logs, progress) = run(&[bad], &out, OfficeKind::PdfToExcel, false, &cancel);
    let o = res.expect("单文件失败仍是 done（worker 级不失败）");
    assert_eq!(o.ok, 0);
    assert!(!o.cancelled);
    assert_eq!(logs.len(), 3, "logs={logs:?}");
    assert_eq!(logs[0], "▸ 转换 bad.pdf → Excel");
    assert!(logs[1].starts_with("  ✘ 失败："), "logs[1]={}", logs[1]);
    assert!(logs[2].starts_with("✅ 转换结束：0/1 个文件，耗时 "), "logs[2]={}", logs[2]);
    assert!(progress.is_empty());
}

#[test]
fn word2pdf_via_com() {
    let _g = setup();
    if !backend_ready() {
        return;
    }
    let dir = tmp_dir("word2pdf");
    let docx = dir.join("测试文档.docx");
    py(DOCX_MAKE, &[docx.to_str().unwrap()]);
    let out = dir.join("out");
    let cancel = AtomicBool::new(false);
    let (res, logs, progress) = run(&[docx], &out, OfficeKind::WordToPdf, false, &cancel);
    let o = match res {
        Ok(o) => o,
        Err(e) => {
            if com_unavailable(&e) {
                eprintln!("[skip] 本机 COM 不可用：{e}");
                return;
            }
            panic!("word2pdf 失败：{e}");
        }
    };
    assert_eq!(o.ok, 1);
    assert_eq!(o.mode, "Office 导出");
    assert!(!o.cancelled);
    assert_eq!(logs[0], "开始调用 Microsoft Office 导出 1 个文件…");
    assert_eq!(logs[1], "  ✔ 测试文档.docx");
    assert!(logs[2].starts_with("✅ 转换结束：1/1 个文件，耗时 "), "logs[2]={}", logs[2]);
    assert_eq!(progress, vec![(100, "正在导出 1/1".to_string())]);

    let pdf = out.join("测试文档.pdf");
    assert!(pdf.is_file(), "未生成 {}", pdf.display());
    let bytes = fs::read(&pdf).unwrap();
    assert!(bytes.starts_with(b"%PDF"), "输出不是 PDF");
    assert!(bytes.len() > 1000);
}

#[test]
fn excel2pdf_via_com() {
    let _g = setup();
    if !backend_ready() {
        return;
    }
    let dir = tmp_dir("excel2pdf");
    let xlsx = dir.join("测试表格.xlsx");
    py(XLSX_MAKE, &[xlsx.to_str().unwrap()]);
    let out = dir.join("out");
    let cancel = AtomicBool::new(false);
    let (res, logs, progress) = run(&[xlsx], &out, OfficeKind::ExcelToPdf, false, &cancel);
    let o = match res {
        Ok(o) => o,
        Err(e) => {
            if com_unavailable(&e) {
                eprintln!("[skip] 本机 COM 不可用：{e}");
                return;
            }
            panic!("excel2pdf 失败：{e}");
        }
    };
    assert_eq!(o.ok, 1);
    assert_eq!(o.mode, "Office 导出");
    assert!(!o.cancelled);
    assert_eq!(logs[0], "开始调用 Microsoft Office 导出 1 个文件…");
    assert_eq!(logs[1], "  ✔ 测试表格.xlsx");
    assert!(logs[2].starts_with("✅ 转换结束：1/1 个文件，耗时 "), "logs[2]={}", logs[2]);
    assert_eq!(progress, vec![(100, "正在导出 1/1".to_string())]);

    let pdf = out.join("测试表格.pdf");
    assert!(pdf.is_file(), "未生成 {}", pdf.display());
    let bytes = fs::read(&pdf).unwrap();
    assert!(bytes.starts_with(b"%PDF"), "输出不是 PDF");
    assert!(bytes.len() > 1000);
}

#[test]
fn word2pdf_cancel_still_reports_summary() {
    let _g = setup();
    if !backend_ready() {
        return;
    }
    let dir = tmp_dir("word2pdf_cancel");
    let docx = dir.join("c1.docx");
    py(DOCX_MAKE, &[docx.to_str().unwrap()]);
    let out = dir.join("out");
    // 调用前置位：Rust 立刻创建 cancel_file；后端仍会启动 Office，随后在文件循环入口取消。
    let cancel = AtomicBool::new(true);
    let (res, logs, progress) = run(&[docx], &out, OfficeKind::WordToPdf, false, &cancel);
    let o = match res {
        Ok(o) => o,
        Err(e) => {
            if com_unavailable(&e) {
                eprintln!("[skip] 本机 COM 不可用：{e}");
                return;
            }
            panic!("word2pdf cancel 失败：{e}");
        }
    };
    assert_eq!(o.ok, 0);
    assert!(o.cancelled, "应标记为已取消");
    assert_eq!(o.mode, "Office 导出");
    assert_eq!(logs[0], "开始调用 Microsoft Office 导出 1 个文件…");
    assert!(logs.last().unwrap().starts_with("✅ 转换结束：0/1 个文件，耗时 "), "logs={logs:?}");
    assert!(progress.is_empty());
    assert!(!out.join("c1.pdf").exists());
}
