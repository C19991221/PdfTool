//! PDF 发票图片转换工具 —— Rust 全量重构核心库。
//!
//! 模块划分：
//! - [`util`]：自然排序、递归文件扫描、时间戳
//! - [`settings`]：Windows 注册表设置（与原版共享 HKCU\Software\KAIP\Pdf2Img）
//! - [`pdfium_util`]：pdfium 动态库定位与加载
//! - [`pdfops`]：合并 / 拆分 / 加密 / 解密 / PDF→TXT（lopdf + pdfium）
//! - [`imageops`]：图片批量格式转换 / 图片合并为 PDF（image + lopdf）
//! - [`office`]：PDF↔Word/Excel（通过 Python 后端，复用原版 pdf2docx / RapidOCR / COM）

pub mod util;
pub mod settings;
pub mod pdfium_util;
pub mod pdfops;
pub mod imageops;
pub mod office;
pub mod jobs;
