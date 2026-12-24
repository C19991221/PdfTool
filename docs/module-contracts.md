# 模块契约

功能规格：`docs/python-parity-spec.md`（UI 文案 / 日志原文 / 引擎语义）。本文件记录 Rust 重构时各模块的公开接口与行为约定，供维护和二次开发参考。

## 通用约定
- 可用依赖：eframe/egui 0.38、pdfium-render 0.9、image 0.25（features: png,jpeg,webp,bmp,tiff,gif）、rfd 0.18、lopdf 0.48、chrono、rand 0.10、winreg、serde、serde_json、flate2。
- 集成测试可用 `cargo test --release --test test_xxx` 单独运行某个模块。
- 测试产物默认写到系统临时目录的 `pdftool-rs-tests`（可用 `PDFTOOL_TEST_TMP` 覆盖），不要污染项目目录。
- 集成测试的 Python 解释器通过 `PDFTOOL_PYTHON` 指定；需装有 `requirements.txt` 的依赖，交叉校验另用 PyMuPDF（`fitz`）。运行前可设 `PYTHONUTF8=1`。
- 样例：`tests/fixtures/multipage/发票合集_2026.pdf`（12 页模拟发票）、`tests/fixtures/in/scan.pdf`（无文字层扫描件）、`tests/fixtures/in/text.pdf`。均为合成数据。
- 错误处理：函数返回 `Result<_, String>`，错误信息是给用户看的中文（对齐原版异常文案）。不要 panic。

## 1. pdfops-dev → `src/pdfops.rs` + `tests/test_pdfops.rs`

依赖：`lopdf` 0.48（合并/拆分/加密/解密）、`pdfium-render` 0.9（TXT 文字提取）。`crate::pdfium_util::load_pdfium()` 已实现（定位 pdfium.dll 并绑定）。

```rust
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// 按给定顺序合并多个 PDF → out。返回总页数。
/// progress(idx_1based, total_files, 源文件 basename)，每个文件合并后调用一次。
pub fn merge_pdfs(paths: &[PathBuf], out: &Path, progress: &mut dyn FnMut(usize, usize, &str)) -> Result<usize, String>;

/// 拆分一个 PDF。group_size<=1 → 逐页；>1 → 每 group_size 页一组（最后一组可不满）。
/// 输出命名：单页 `{stem}_第{start+1:03}页.pdf`；多页 `{stem}_第{start+1:03}-{end:03}页.pdf`（end 为 1-based 末页号，如 001-003）。
/// progress(done_parts_1based, total_parts, 输出文件 basename)，每个输出文件写完调用一次。返回输出路径列表。
pub fn split_pdf(path: &Path, out_dir: &Path, group_size: usize, progress: &mut dyn FnMut(usize, usize, &str)) -> Result<Vec<PathBuf>, String>;

/// AES-256 加密（user_pw = owner_pw = password），写 out。
pub fn encrypt_pdf(path: &Path, out: &Path, password: &str) -> Result<(), String>;

/// 解密写 out（去掉密码保护）。密码错误必须返回 Err("密码错误，无法解密（请检查密码是否正确）")。
/// 输入本来就未加密时：直接复制/另存为无密码 out（原版允许）。
pub fn decrypt_pdf(path: &Path, out: &Path, password: &str) -> Result<(), String>;

/// PDF → TXT。每页：text = 页文字.trim()；非空则先 push text 并累加 chars（Unicode 字符数）；
/// 然后每页都 push "----- 第 {pno} 页 -----"；最后 lines.join("\n") 以 UTF-8 写入 out（无末尾换行）。
/// 返回总字符数；cancel 在每页开始时检查（取消则停止并写出已累积内容）。
/// progress(pno_1based, total_pages, format!("第 {pno} 页")) 每页一次。
/// 文字提取用 pdfium：page.text()?.all()（注意逐页取文字失败要返回 Err）。
pub fn pdf_to_txt(path: &Path, out: &Path, progress: &mut dyn FnMut(usize, usize, &str), cancel: &AtomicBool) -> Result<usize, String>;
```

要点：
- 合并：不能简单丢对象（要处理 page 继承属性 MediaBox/CropBox/Rotate/Resources、Parent、Catalog/Pages 树）。可参考 lopdf 自带 examples/merge.rs（cargo registry 源码 `...\.cargo\registry\src\...\lopdf-0.48.0\examples\merge.rs`）与 `doc.get_pages()`。合并后输出可被 PyMuPDF 正常打开且页序/页数正确。可 `doc.compress()`。
- 拆分：可 `Document::load(path)` → clone → `delete_pages(&[保留页号...])` → save；页数多时性能可接受即可。也可手工建 Pages 树。
- 加密：lopdf 0.48 `EncryptionVersion::V5 { encrypt_metadata: true, crypt_filters, file_encryption_key: [u8;32], stream_filter, string_filter, owner_password, user_password, permissions }` + `EncryptionState::try_from(...)` + `doc.encrypt(&state)` + `doc.save(out)`。随机 key 用 `rand`（0.10 API 注意：`rand::rng()` / `random::<[u8;32]>()` 或 `rand::RngCore::fill_bytes`）。
- 解密：`Document::load_with_options(path, LoadOptions::with_password(pwd))` 或 load 后 `doc.decrypt(pwd)`；**错误密码必须映射成上面那句中文**。已加密文档保存时不要保留 Encrypt 字典。
- TXT：pdfium-render `page.text()?.all()` 的文字顺序/换行可能与 PyMuPDF 略有差异（可接受）；但分隔符/格式/计数必须对齐。注意 `text()` 返回 Result，错误转 String。
- 验证：用 Python + fitz 检查：merge 页数与页面顺序（可插入带不同文本的页）；split 文件名与页数；encrypt 后 `doc.needs_pass==True`、`doc.authenticate(pwd)`、错密码失败；decrypt 后 `needs_pass==False` 且页数一致；txt 文件内容与字符数。也测中文文件名。

## 2. imageops-dev → `src/imageops.rs` + `tests/test_imageops.rs`

```rust
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub const IMAGE_EXTS: &[&str] = &[".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tiff", ".tif", ".gif"];
pub const OUT_FORMATS: &[&str] = &["png", "jpg", "webp", "bmp", "tiff", "gif"];

/// 递归扫描 + 自然排序（用 crate::util::find_files(dir, IMAGE_EXTS)）。
pub fn find_images(dir: &Path) -> Vec<PathBuf>;

/// 批量格式转换。输出 `{src_stem}.{target.lower()}` 到 out_dir。
/// progress(idx_1based, total, 源文件 basename)，每个文件（无论成败）调用一次。
/// 返回 (成功数, 错误列表)；错误字符串格式 `{basename}：{err}`（全角冒号）。
/// target 不合法 → 返回 (0, vec![format!("不支持的目标格式：{target}")])。
pub fn convert_images(images: &[PathBuf], out_dir: &Path, target: &str, progress: &mut dyn FnMut(usize, usize, &str), cancel: &AtomicBool) -> (usize, Vec<String>);

/// 每图一页生成 PDF。页尺寸：w_pt = w_px*72/96, h_pt = h_px*72/96；若 w_pt>595 则等比缩到宽 595。
/// 每图先 EXIF 方向校正。progress(idx_1based, total, 源 basename) 每页一次；cancel 每张前检查。
/// 0 页 → Err("没有生成任何页面（可能已取消）")。返回页数。
pub fn images_to_pdf(images: &[PathBuf], out_path: &Path, progress: &mut dyn FnMut(usize, usize, &str), cancel: &AtomicBool) -> Result<usize, String>;
```

语义细节（对齐 `core/image_engine.py`，见 python-parity-spec.md 第 81-87 行）：
- 动图（GIF/WebP）取第一帧；EXIF 方向要转正（`ImageDecoder::orientation()` + `DynamicImage::apply_orientation`，或 image 0.25 的 `ImageReader` API）。
- JPG/BMP 不支持透明：若带 alpha（RGBA/LA/调色板透明）→ 铺白底合成 RGB；否则转 RGB。
- GIF：输出调色板/可正常打开的 GIF（image 的 GifEncoder 可编码 RGBA/RGB；验证输出可被 PIL 打开）。
- WEBP：原版 quality=92 有损；image 0.25 的 `WebPEncoder::new_lossless` 只能无损（输出更大但可用）。先看 image crate 是否有有损入口；没有就无损并在汇报里说明偏差。
- 其它格式 png/bmp/tiff 正常编码；透明保留。
- `images_to_pdf`：用 lopdf 手工建 PDF：每页一个 Image XObject（可统一转 RGB8 + 白底后编码 JPEG（quality 约 90）或 Flate RGB 流），Resources/XObject，内容流 `q W 0 0 H 0 0 cm /Im0 Do Q`；页面树 Catalog。验证：fitz 打开页数、page.rect 尺寸（误差 <0.1）、`page.get_images()` 非空、render 出来非空白。
- 测试素材：用 Python + PIL 生成（RGBA PNG、带透明 GIF、动图 GIF、JPG、BMP、TIFF、WEBP；含 EXIF orientation 的 JPG 可用 PIL 写 exif）。验证输出格式/尺寸/透明度（白底）。

## 3. office-dev → `backend/office_backend.py` + `src/office.rs` + `tests/test_office.rs`

### 3.1 架构
Rust UI 启动 Python 后端进程（复用原版 `core/office_engine.py` 的成熟实现：pdf2docx 版面还原、RapidOCR、find_tables 表格提取、win32com Office 导出）。后端脚本 = 原版 office_engine 逻辑 + 原版 `OfficeConvertWorker.run()` 的日志/进度编排（见 `core/workers.py:93-166`）。Rust 端只负责找 Python、传 JSON 请求、读 JSON Lines 事件、取消。

### 3.2 协议（UTF-8，一行一个 JSON）
Rust → Python：启动进程后向 stdin 写**一行** JSON（然后关闭 stdin）：
```json
{"kind":"pdf2word","files":["C:\\in\\a.pdf"],"out_dir":"C:\\out","use_ocr":false,"cancel_file":"C:\\Temp\\pdftool_cancel_xxx.flag"}
```
`kind` ∈ `pdf2word` | `pdf2excel` | `word2pdf` | `excel2pdf`。

Python → Rust（stdout，逐行 flush）：
```json
{"type":"log","text":"▸ 转换 a.pdf → Word"}
{"type":"progress","pct":25,"text":"1/2  a.pdf  ·  第 3/10 页"}
{"type":"done","ok":2,"mode":"版面还原","cancelled":false}
{"type":"failed","message":"..."}
```
- 日志文本与原版 workers.py **逐字一致**（不带 `[HH:MM:SS]` 前缀，前缀由 Rust UI 加）：如 `  ✔ 完成 → a.docx（OCR 识别）`、`✅ 转换结束：2/2 个文件，耗时 1.2 秒`、`⚠ 已取消任务`、`  ✘ 失败：...`、`开始调用 Microsoft Office 导出 N 个文件…` 等。
- progress pct 为 int 0..100（公式同 workers.py）；text 同 workers.py（`{idx}/{n}  {name}  ·  第 {done}/{total} 页`、`正在导出 {done}/{n}`）。
- 结束必须发一条 `done` 或 `failed`。正常完成（含取消）用 done；worker 级异常用 failed。
- **stdout 只能有协议 JSON**：启动时保存 `proto = sys.stdout`，把 `sys.stdout` 重定向到 `sys.stderr`（防止库 print 污染）；协议写出用 `proto.write(json.dumps(..., ensure_ascii=False) + "\n"); proto.flush()`。stdout 需 UTF-8（`PYTHONUTF8=1` 由 Rust 设，另在脚本里 reconfigure）。
- 取消：Rust 在用户点取消后创建 `cancel_file`（空文件）；后端用 `os.path.exists(cancel_file)` 判断（= 原版 cancel_cb）。pdf2word/pdf2excel：遇到取消 → 原版 `_Cancelled` → 发 `{"type":"log","text":"⚠ 已取消任务"}` + `{"type":"done","ok":0,"mode":"已取消","cancelled":true}`。word2pdf/excel2pdf：`office_to_pdf` 的 cancel_cb 生效后按原版返回，继续发 `✅ 转换结束...` 再 done。
- 原版 office_engine 的 `_Cancelled`、`_has_text_layer`、`_ocr_page_lines`、`pdf_to_word`、`pdf_to_excel`、`_write_text_and_tables`、`_clean_cell`、`office_to_pdf`、`find_office_files` 全部照搬（import 路径改为同目录 / 直接内联）。`_get_ocr()` 等保持惰性。注意原版在 import pdf2docx 后 `logging.getLogger().setLevel(logging.WARNING)`，必须保留（否则日志刷屏），并确保日志走 stderr。

### 3.3 Rust `src/office.rs`
```rust
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OfficeKind { PdfToWord, PdfToExcel, WordToPdf, ExcelToPdf }

impl OfficeKind {
    pub fn from_index(i: usize) -> Self;          // 0..3 同 OFFICE_TYPES 顺序；越界→PdfToWord
    pub fn key(self) -> &'static str;             // "pdf2word" 等
    pub fn is_pdf_out(self) -> bool;              // PdfToWord | PdfToExcel
}

pub struct OfficeOutcome { pub ok: usize, pub mode: String, pub cancelled: bool }

/// 递归找 Word(.docx/.doc) 或 Excel(.xlsx/.xls) 文件，自然排序。
pub fn find_office_files(dir: &Path, kind: OfficeKind) -> Vec<PathBuf>;

/// 启动后端跑一批文件。log 收到不带时间戳的日志行；progress 收到 (pct, 状态文本)。
/// Err = worker 级失败（UI 显示「处理失败」对话框）。
pub fn run_office_batch(
    files: &[PathBuf], out_dir: &Path, kind: OfficeKind, use_ocr: bool, cancel: &AtomicBool,
    log: &mut dyn FnMut(String), progress: &mut dyn FnMut(i32, String),
) -> Result<OfficeOutcome, String>;

/// 后端是否可用（可选实现；UI 预检用）。
pub fn backend_available() -> bool;
```

后端定位顺序（office.rs 实现）：
1. 环境变量 `PDFTOOL_OFFICE_BACKEND`（.exe → 直接运行；.py → 用 Python 运行）；
2. exe 同目录 `backend\office_backend.exe`（PyInstaller 打包产物，由 `build.ps1` 生成）；
3. 开发期：`env!("CARGO_MANIFEST_DIR")/backend/office_backend.py`，Python 解释器依次：`PDFTOOL_PYTHON` 环境变量 → exe 同目录 `backend\python\python.exe` → `python` → `py -3`；
4. 找不到 → Err("未找到 Office 后端（需要 backend\\office_backend.exe 或可用的 Python 环境）")。

进程细节：Command 设 `PYTHONUTF8=1`、`PYTHONIOENCODING=utf-8`；stdin 写请求 JSON；stdout 用独立线程按行读→mpsc；stderr 收集尾部（失败时拼进错误信息）；主循环 `recv_timeout(50ms)` 时检查 cancel → 首次为真时创建 cancel_file；进程提前退出且没有 done/failed → Err（含 stderr 尾部）；结束后删 cancel_file。`cancelled` 字段可忽略/透传。

测试：用 Python 跑后端（`PDFTOOL_PYTHON` 指向测试解释器），对 `tests/fixtures/multipage/发票合集_2026.pdf` 做 pdf2word（版面还原 + OCR）与 pdf2excel，验证产出 docx/xlsx 存在且可读（python-docx/openpyxl），日志/进度事件符合预期；测 word2pdf/excel2pdf（用 python-docx/openpyxl 造文件，需本机装 Word/Excel — 若 COM 不可用则记录实际错误）；测取消（预创建 cancel_file 或在测试中另起线程置位）。
