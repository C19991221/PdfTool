# 第三方组件与许可声明

PdfTool 的原创源代码以 [MIT License](LICENSE) 发布。发行包（`dist/PdfTool/`）、
`office_backend.exe` 及本仓库中的第三方组件仍分别受其原许可约束，详见下表。
本文件不改变任何第三方许可的条款。

> **重要：PyMuPDF / AGPL-3.0**
>
> `office_backend.exe` 使用 PyMuPDF 读取 PDF。PyMuPDF 采用 **AGPL-3.0 或 Artifex 商业许可** 双许可。
> 因此，包含 `office_backend.exe` 的二进制发行包整体应按 **AGPL-3.0** 的条款分发：
> 随附本仓库对应版本的完整源代码（含 `build.ps1`、`backend/office_backend.spec` 等构建脚本）
> 与 AGPL-3.0 许可全文（见 [LICENSES/AGPL-3.0.txt](LICENSES/AGPL-3.0.txt)）。
> 如不希望按 AGPL-3.0 分发，可向 Artifex 购买商业许可，或不分发 `office_backend.exe`。
> 仅使用纯 Rust 前端（不包含 `backend/`）时不受 PyMuPDF 的 AGPL 约束。

## 随发行包分发的组件

| 组件 | 版本（开发时） | 许可 | 用途 |
|---|---|---|---|
| [PyMuPDF](https://pymupdf.readthedocs.io/) | 2.3 | AGPL-3.0 / Artifex 商业许可 | Office 后端 PDF 读取 / 渲染 |
| [pdf2docx](https://github.com/ArtifexSoftware/pdf2docx) | 0.5.13 | MIT | PDF → Word（版面还原） |
| [python-docx](https://python-docx.readthedocs.io/) | 1.2.0 | MIT | Word 读写 |
| [openpyxl](https://openpyxl.readthedocs.io/) | 3.1.5 | MIT | Excel 读写 |
| [pywin32](https://github.com/mhammond/pywin32) | 312 | PSF License | Word/Excel → PDF（COM 自动化） |
| [RapidOCR ONNX Runtime](https://github.com/RapidAI/RapidOCR) | 1.4.4 | Apache-2.0 | 本地 OCR |
| [ONNX Runtime](https://onnxruntime.ai/) | 1.32.0 | MIT | OCR 推理运行时 |
| [Pillow](https://python-pillow.org/) | 13.0.0 | MIT-CMU | 图像处理 |
| [NumPy](https://numpy.org/) | 2.4.6 | BSD-3-Clause | 数值计算 |
| [opencv-python](https://github.com/opencv/opencv-python) | 5.1.0.95 | Apache-2.0 | OCR 图像预处理 |
| [Shapely](https://shapely.readthedocs.io/) | 2.2.0 | BSD-3-Clause | 版面几何计算 |
| [lxml](https://lxml.de/) | 6.2.1 | BSD-3-Clause | XML 处理 |
| [PyYAML](https://pyyaml.org/) | 6.0.5 | MIT | OCR 配置 |
| [fontTools](https://fonttools.readthedocs.io/) | 4.69.1 | MIT | 字体处理 |
| Python | 3.11.9 | PSF License | Office 后端的嵌入运行时 |
| [PyInstaller](https://pyinstaller.org/) | 6.22.3 | GPL-2.0 + bootloader exception | 打包 `office_backend.exe` |

以上包的传递依赖（例如 altgraph、pefile、packaging、pywin32-ctypes、tqdm、colorama 等）
也可能随 `office_backend.exe` 一起打包（以 PyInstaller 归档为准）；它们均采用宽松许可。
各包的许可元数据可在构建环境中通过 `importlib.metadata` 查看，依赖来源见
[`backend/requirements.txt`](backend/requirements.txt)。

## PDF 引擎与字体

| 组件 | 版本 / 来源 | 许可 | 许可文件 |
|---|---|---|---|
| PDFium（Google / Chromium） | [pdfium-binaries](https://github.com/bblanchon/pdfium-binaries) 预编译 DLL | BSD-3-Clause | [LICENSES/PDFium-LICENSE.txt](LICENSES/PDFium-LICENSE.txt) |
| pdfium-binaries 打包脚本 / 产物 | 2025 | MIT | [LICENSES/pdfium-binaries-LICENSE.txt](LICENSES/pdfium-binaries-LICENSE.txt) |
| Noto Sans SC 界面字体 | 随仓库 `assets/NotoSansSC-Regular.ttf` | SIL Open Font License 1.1 | [assets/OFL-NotoSansSC.txt](assets/OFL-NotoSansSC.txt) |
| Noto Sans Symbols 2 符号字体 | 随仓库 `assets/NotoSansSymbols2-Regular.ttf`（[google/fonts](https://github.com/google/fonts/tree/main/ofl/notosanssymbols2)） | SIL Open Font License 1.1 | [assets/OFL-NotoSansSymbols2.txt](assets/OFL-NotoSansSymbols2.txt) |
| Noto Emoji 符号字体 | 随仓库 `assets/NotoEmoji-Regular.ttf`（取自 egui 0.38.1 默认字体集） | SIL Open Font License 1.1 | [assets/OFL-NotoEmoji.txt](assets/OFL-NotoEmoji.txt) |

## Rust 直接依赖

版本范围见 `Cargo.toml`，实际锁定版本见 `Cargo.lock`。所有 Rust 依赖均采用宽松许可
（MIT / Apache-2.0 / BSD / Zlib 等，可在相应 crate 的仓库或 `cargo metadata` 中查看）；
未修改这些 crate 的源代码。

| crate | 版本 | 许可 |
|---|---|---|
| chrono | 0.4.46 | MIT OR Apache-2.0 |
| eframe | 0.38.1 | MIT OR Apache-2.0 |
| egui | 0.38.1 | MIT OR Apache-2.0 |
| flate2 | 1.1.11 | MIT OR Apache-2.0 |
| image | 0.25.10 | MIT OR Apache-2.0 |
| lopdf | 0.48.0 | MIT |
| pdfium-render | 0.9.8 | MIT OR Apache-2.0 |
| rand | 0.10.5 | MIT OR Apache-2.0 |
| rfd | 0.18.0 | MIT |
| serde | 1.0.230 | MIT OR Apache-2.0 |
| serde_json | 1.0.157 | MIT OR Apache-2.0 |
| winreg | 0.56.0 | MIT |

## 验证样例

`tests/fixtures/` 下的 PDF 与测试中生成的图片均为脚本合成的模拟数据，不含任何真实发票、
个人信息或第三方摄影作品。
