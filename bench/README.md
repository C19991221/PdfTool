# Benchmark 原始数据与测法

本目录保存一份开发机上的实测数据，用来量化 Rust 重构前后的启动与转换差异。

> 环境：Windows 10 专业工作站版 19045 x64、Intel Core i5-1240P（12 核 16 线程）、16 GB 内存。
> 同一台机器、相同计量脚本；不是隔离的实验室环境，结果会随磁盘缓存、杀毒软件、系统负载波动，仅供量级参考。

## 启动测量

测量脚本：[measure_startup.ps1](measure_startup.ps1)。

    .\bench\measure_startup.ps1 -Exe (Resolve-Path .\dist\PdfTool\PdfTool.exe) -Runs 8 -Label 'Rust dist' -OutFile .\bench\startup_rust_dist.json

做法：

1. Start-Process 启动被测 exe 并立即开始计时（Stopwatch）。
2. 轮询 Process.MainWindowHandle 与 MainWindowTitle（Thread.SpinWait(500)，不是事件钩子）：
   handle_ms = 第一个非零窗口句柄的时间；title_ms = 标题第一次非空的时间。
3. 标题出现后再等 800 ms，读取稳定后的工作集（ws_mb_settled）、私有内存
   （private_mb_settled）与线程数（threads_settled），然后关闭窗口。
4. 先预热 1 轮（丢弃），再记录 8 轮，每轮间隔 700 ms。
5. 表中“中位”采用脚本的上中位数：8 个值排序后取第 5 个（sorted[floor(n/2)]），与
   measure_startup.ps1 的 summary 输出一致。

| 文件 | 被测对象 | 说明 |
|---|---|---|
| [startup_python_dist.json](startup_python_dist.json) | 原版 Python + PySide6 的 dist | 重构前基线，8 轮 |
| [startup_python_lazy.json](startup_python_lazy.json) | Python 惰性导入实验版 | 未随仓库发布；验证“不启动时就不 import 重依赖”的收益，8 轮 |
| [startup_rust_proto.json](startup_rust_proto.json) | Rust 原型（仅 PDF→PNG） | 早期验证 pdfium 路径，8 轮 |
| [startup_rust_full.json](startup_rust_full.json) | target\release\PdfTool.exe（未打包） | 全功能发布构建，8 轮 |
| [startup_rust_dist.json](startup_rust_dist.json) | dist\PdfTool\PdfTool.exe（最终发布形态） | **主对比数据**，8 轮 |

汇总（title_ms，窗口标题可见耗时，毫秒）：

| 版本 | 上中位 | 范围 | 均值 |
|---|---:|---:|---:|
| Python 原版 dist | 1451.5 | 1351.6–1577.2 | 1454.8 |
| Python 惰性导入实验 | 810.2 | 746.9–862.4 | 798.9 |
| Rust dist（最终） | 133.5 | 118.5–141.0 | 132.6 |

说明：Python 的窗口标题由 Qt 设置，标题可见晚于窗口句柄；Rust 版两者相差约 110 ms 左右。
“窗口出现”统一以标题可见为准，未按不同 UI 框架分别调整口径。

## 转换对比（原型阶段）

文件：[conversion_rounds.csv](conversion_rounds.csv)、[conversion_wall.txt](conversion_wall.txt)。

- 样张：12 页中文发票合成 PDF（发票合集_2026.pdf，无隐私数据），200 DPI，PNG。
- conversion_rounds.csv：同一模板的 5 轮交替测量，列 rust_convert_ms 为 Rust 原型
  --bench 的转换耗时，python_convert_ms 为 Python + PyMuPDF 的转换耗时。
  Rust 276.1 ms vs Python 865.6 ms（中位，约 3.1×）。
- conversion_wall.txt：外部进程口径的墙钟时间（转换 + 进程启动/退出），Rust 354.8 ms
  vs Python 1082.9 ms；另记录内存峰值与 PNG 体积（Rust 用快速压缩，体积更大）。
- 这是 **原型阶段** 的对照，用于选定 pdfium 渲染路径；最终全功能版复用同一路径，但未对每种
  参数重新做转换基准。启动测量则是对最终 dist 重新做的。
