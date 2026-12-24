# PdfTool · PDF 发票图片转换工具（Rust 重写版）

把重复的发票 PDF 处理变简单：批量转图片、PDF ↔ Word/Excel、合并拆分、加解密、图片转换都在一个本地桌面工具里完成。

本仓库是原 Python + PySide6 项目的 **Rust 重写版 v2.0.0**：保留原有的操作流程、按钮文案、输出命名和注册表设置，重写了主界面与 PDF/图片处理链路。启动从约 **1.45 秒** 降到约 **0.13 秒**（约 **10.9×**），稳定工作集从 **199.9 MB** 降到 **85.5 MB**。

![PdfTool 主界面：PDF 转图片完成后的日志与进度](docs/screenshot.png)

> 截图为合成样例，演示路径为 `D:\PdfToolDemo\input` / `D:\PdfToolDemo\output`，不含真实发票或个人信息。

## 快速开始

1. 在仓库的 **Releases** 页面下载最新的 `PdfTool-v2.0.0-win-x64.zip`。
2. 解压到任意目录（解压后约 404 MB），运行 `PdfTool.exe`。
3. 选择输入/输出文件夹，按界面提示操作即可。

- 系统要求：Windows 10/11 x64。无需安装 Python；除“Word/Excel → PDF”需要本机有 Microsoft Office 外，其余功能不依赖外部环境。
- `dist\PdfTool\`（或解压目录）必须保持完整：`PdfTool.exe`、`pdfium.dll` 和 `backend\` 要在同一目录结构中，不能只拷 exe。
- 程序未做代码签名，首次运行可能遇到 Windows SmartScreen 提示。
- 设置保存在 `HKCU\Software\KAIP\Pdf2Img`（与原版相同）。首次运行会继承原版已保存的目录、DPI、关键词规则等；如需重置，关闭程序后删除该注册表键再启动。

> 本仓库只包含 Rust 重写版，不包含原 Python 实现。原版仅作为性能基线与功能参照；完整对比数据在 [bench/README.md](bench/README.md)。

## 性能实测

同一台开发机（Windows 10 x64、Intel i5-1240P 12 核 16 线程、16 GB 内存），同一套计量脚本；先预热 1 轮，再记录 8 轮，表中为 8 个值的上中位（排序后第 5 个）：

| 指标 | 原版 Python + PySide6 | **Rust 版 v2.0.0** | 变化 |
|---|---:|---:|---:|
| 窗口标题首次可见 | 1451.5 ms | **133.5 ms** | **约 10.9× 更快** |
| 窗口可见范围（8 轮） | 1351.6–1577.2 ms | 118.5–141.0 ms | — |
| 稳定后工作集 | 199.9 MB | **85.5 MB** | −57.2% |
| 稳定后私有内存 | 616.2 MB | **43.9 MB** | −92.9% |
| 线程数 | 22 | 13 | — |
| 发行目录体积 | 420.1 MB | 404.4 MB | −3.7% |

- 测法：`Start-Process` 启动 exe 后立即用 `Stopwatch` 计时，轮询 `Process.MainWindowHandle` / `MainWindowTitle`（`Thread.SpinWait(500)`）；标题出现后再等 800 ms 测内存。脚本：[bench/measure_startup.ps1](bench/measure_startup.ps1)。
- 原始数据：[bench/startup_python_dist.json](bench/startup_python_dist.json)（原版）、[bench/startup_rust_dist.json](bench/startup_rust_dist.json)（Rust 最终发布形态）。不是隔离实验室环境，数字会随磁盘缓存、杀毒软件与系统负载波动。
- **PDF 渲染转换**（12 页合成中文发票，200 DPI PNG，原型阶段对照）：PyMuPDF 865.6 ms → pdfium 276.1 ms（约 3.1×）；含进程启动/退出的端到端墙钟 1082.9 ms → 354.8 ms。完整版复用同一条 pdfium 渲染路径，未对每种参数重新做转换基准。

### 为什么更快

- 原版启动时要在窗口出现前加载 `pdf2docx`、`openpyxl`、`python-docx`、RapidOCR、`cv2`、`onnxruntime` 等重依赖；Rust 版启动只创建 egui 窗口，不加载 Office 后端、OCR 模型和 PDF 引擎。
- PDF 渲染改为 Rust 直接调用本机 `pdfium.dll`（首次转换时才加载）；合并、拆分、AES-256 加解密、PDF→TXT 与图片处理由 Rust 的 `lopdf` / `image` 完成，没有 Python 解释器开销。
- PDF ↔ Word/Excel 与 OCR 仍由随包附带的 Python 子进程 `office_backend.exe` 完成，但只在第一次用到时启动；它不会拖慢软件打开。

## 功能

| 模块 | 能做什么 |
|---|---|
| PDF 转图片 | 递归扫描、自然排序、72–600 DPI、关键词范围裁切；输出 `xxx_第001页.png`。 |
| PDF ↔ Word/Excel | PDF→Word（版面还原 / OCR）、PDF→Excel（表格+文本 / OCR）、Word→PDF、Excel→PDF。 |
| 合并 PDF | 多个 PDF 自然排序合并，输出 `合并_YYYYMMDD_HHMMSS.pdf`。 |
| 图片工具 | PNG / JPG / WEBP / BMP / TIFF / GIF 批量互转；多图合并为 PDF；处理透明底、动图首帧与 EXIF 方向。 |
| PDF 工具 | 逐页拆分、每 N 页一组、AES-256 加密、解密、PDF→TXT。 |
| 通用 | 关键词设置、范围裁切预览拖线、进度条、可取消、实时日志、完成弹窗、设置记忆。 |

功能口径见 [docs/python-parity-spec.md](docs/python-parity-spec.md)；模块边界见 [docs/module-contracts.md](docs/module-contracts.md)。

## 实现概览

```
PdfTool.exe  (Rust + egui/eframe + glow，原生窗口)
  ├─ pdfium.dll                     首次 PDF 渲染时加载
  ├─ src/pdfops.rs                 合并 / 拆分 / AES-256 加解密 / TXT
  ├─ src/imageops.rs               图片格式转换 / 图片合并 PDF
  ├─ src/jobs.rs                   后台任务 / 取消 / PDF→PNG 批处理
  ├─ src/office.rs                 按需启动 Office 子进程并转发日志
  ├─ src/settings.rs               注册表 HKCU\Software\KAIP\Pdf2Img
  ├─ src/pdfium_util.rs            定位并加载 pdfium.dll
  └─ src/util.rs / main.rs / lib.rs

backend/office_backend.exe         PyInstaller 冻结的 Python 3.11 子进程（按需）
  └─ pdf2docx · python-docx · openpyxl · RapidOCR · PyMuPDF · pywin32
```

`office_backend.exe` 自带 Python 运行时与依赖，所以用户机器不需要装 Python。**Rust 主程序目前不是 100% 纯 Rust**：Office 相关转换与 OCR 保留了 Python 生态，以换取与原版一致的效果。

### 目录

```
src/            Rust 源码
backend/        Office 后端源码与 PyInstaller 规格（office_backend.py / .spec / requirements.txt）
tests/          31 项集成测试与全合成测试素材
assets/         中文字体、符号字体、图标及 OFL 许可文本
pdfium/bin/     预编译 pdfium.dll（BSD-3-Clause）
docs/           功能规格、模块契约、界面截图
bench/          启动/转换基准原始数据与测量脚本
build.ps1       一键构建脚本（Rust exe + 组装 dist）
```

`dist/`、`target/`、`build/` 是构建产物且不入库；Release zip 就是 `dist/PdfTool/` 的内容。

## 从源码构建

前置条件：Windows 10/11 x64；Rust 稳定版（`cargo` / `rustc`，开发时 1.100.1）；PowerShell 7+ 或 Windows PowerShell 5.1。若要重建 Office 后端，还需要 Python 3.11 x64 及其依赖：

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r backend\requirements.txt
```

全新克隆后的第一次构建（同时用 PyInstaller 生成 `build\backend-dist\office_backend`）：

```powershell
.\build.ps1 -RebuildBackend -BackendPython .\.venv\Scripts\python.exe
```

之后只改 Rust 时：

```powershell
.\build.ps1                # cargo build --release 并重新组装 dist\PdfTool
.\build.ps1 -SkipCargo     # 不重编 Rust，仅重新组装（需要已有 target 与 backend-dist）
```

脚本会执行 `cargo build --release`，复制 `PdfTool.exe`、`pdfium.dll`、Office 后端与资源，并把 System32 中 4 个新版 VC 运行库复制到 `backend\_internal`（onnxruntime 需要；缺少时脚本会警告，OCR 可能不可用）。若 PowerShell 提示禁止运行脚本，可在当前窗口临时执行 `Set-ExecutionPolicy -Scope Process Bypass`。

公开发布 zip 使用了 `--remap-path-prefix` 重映射构建机路径，exe 中不含构建机的用户名或绝对目录；`build.ps1` 未设置该参数，自行本地构建不受影响。

## 测试

```powershell
$env:PDFTOOL_PYTHON = (Resolve-Path .\.venv\Scripts\python.exe)
cargo test --release -- --test-threads=1
```

- 共 31 项：lib 2、imageops 9、office 13、pdfops 7；运行结果应为 31 passed / 0 failed。
- 测试自动使用仓库内 `tests/fixtures/`（全合成 PDF）和 `pdfium/bin/pdfium.dll`；测试产物默认写到系统临时目录 `pdftool-rs-tests`，可用 `PDFTOOL_TEST_TMP` 指定其它位置。
- `PDFTOOL_TEST_FIXTURES` 可指向另一套测试素材；`PDFTOOL_PYTHON` 必须装有 `backend/requirements.txt` 中的依赖（用于生成素材与交叉校验）。
- 没有安装 Microsoft Office 时，Word/Excel→PDF 的 COM 用例会说明原因并跳过。

## 已知差异与限制

- PDF ↔ Word/Excel、OCR 仍在随包的 Python 子进程里；首次使用这些功能时会启动 `office_backend.exe`，需要数百毫秒并占用更多内存。启动基准测的是主窗口出现与空闲后的稳定状态（不含该子进程）。
- PDF→图片使用快速 PNG 压缩（`CompressionType::Fast`）换速度；同样参数下输出可能比原版更大（原型 12 页 200 DPI 样张：4.54 MB vs 1.93 MB）。
- 界面由 egui 原生重绘，观感接近原版流程，但不是逐像素复刻。
- 仅支持 Windows x64；`PdfTool.exe` 未嵌入 exe 文件资源图标（窗口/任务栏图标来自 `assets/icon.png`），且未做代码签名。
- PDF 渲染对照数据来自原型阶段（见 bench），最终版复用同一路径但未逐参数重测；启动数据是对最终发行版重新测的。

## 隐私

- 本地处理：程序不发起网络请求、没有遥测、不会上传文件或数据。
- 只读写你选择的输入/输出目录，以及本机注册表 `HKCU\Software\KAIP\Pdf2Img` 中的设置。
- 仓库中的测试 PDF、图片与截图样例均为合成数据；不包含真实发票、账号或任何个人路径。

## 许可

原创源代码以 [MIT License](LICENSE) 发布。二进制发行包含第三方组件，尤其 `office_backend.exe` 使用了 AGPL-3.0 / 商业双许可的 PyMuPDF，因此**包含后端的发行 zip 整体应按 AGPL-3.0 分发**（对应源码即本仓库）；如不需要该后端可只使用纯 Rust 前端（MIT）。完整的组件版本、许可与 OFL 字体文本见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) 和 [LICENSES/](LICENSES/)。

## 文档

- [bench/README.md](bench/README.md)：基准方法、原始数据与转换对照
- [docs/python-parity-spec.md](docs/python-parity-spec.md)：与原版对齐的功能规格
- [docs/module-contracts.md](docs/module-contracts.md)：模块契约
- [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)：第三方组件与许可证