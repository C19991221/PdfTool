//! pdfium 动态库定位与加载。
//! 查找顺序：环境变量 PDFTOOL_PDFIUM_DLL → 可执行文件同目录 pdfium.dll → 当前目录 pdfium.dll。
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use pdfium_render::prelude::Pdfium;

pub fn pdfium_dll_path() -> PathBuf {
    if let Some(p) = std::env::var_os("PDFTOOL_PDFIUM_DLL") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join("pdfium.dll");
            if p.exists() {
                return p;
            }
            // 开发期：target/release/PdfTool.exe → 项目根/pdfium/bin/pdfium.dll
            let dev = dir.join("pdfium").join("bin").join("pdfium.dll");
            if dev.exists() {
                return dev;
            }
        }
    }
    let cwd = Path::new("pdfium.dll");
    if cwd.exists() {
        return cwd.to_path_buf();
    }
    PathBuf::from("pdfium.dll")
}

/// pdfium-render 的绑定是进程级 OnceCell：只能 bind 一次。缓存 Pdfium 实例，
/// 否则同进程第二次 bind_to_library 会报 PdfiumLibraryBindingsAlreadyInitialized。
static PDFIUM: OnceLock<Result<Pdfium, String>> = OnceLock::new();

pub fn load_pdfium() -> Result<&'static Pdfium, String> {
    PDFIUM
        .get_or_init(|| {
            let lib = pdfium_dll_path();
            let bindings = Pdfium::bind_to_library(&lib)
                .map_err(|e| format!("无法加载 PDF 引擎 pdfium（{}）：{e}", lib.display()))?;
            Ok(Pdfium::new(bindings))
        })
        .as_ref()
        .map_err(|e| e.clone())
}
