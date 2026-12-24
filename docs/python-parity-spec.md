# Python 原版功能规格（全量 Rust 重构依据）

来源：ui/main_window.py（765 行）、core/workers.py（305 行）、ui/dialogs.py（248 行）、ui/crop_preview.py（159 行）、core/office_engine.py、core/settings_store.py 的逐行阅读。

## 窗口 / 布局
- 标题 `PDF 发票图片转换工具`；resize 1120x840；min 980x720；v2.0。
- header：标题、副标题 `批量转换 · 关键字裁剪 · PDF 合并 · 图片工具 · PDF 工具 · 设置自动记忆`、右侧 `v2.0`。
- 文件路径卡：输入文件夹（placeholder `存放 PDF 发票的文件夹`）、输出文件夹（placeholder `转换后的图片 / 合并后的 PDF 存放位置`），各带 浏览… 按钮；选择后日志 `输入文件夹：{d}` / `输出文件夹：{d}`。
- 5 个 tab：`PDF 转图片`、`PDF ↔ Word/Excel`、`合并 PDF`、`图片工具`、`PDF 工具`（原版没有设置 tab）。
- 底部 `处理进度与结果`：进度条 0-100、status_label（初始 `就绪`）、日志 QPlainTextEdit（最高 150px，深色 #0F172A/#D1E7FF，只读，placeholder `处理日志将显示在这里…`）。每条日志 `[HH:MM:SS] text`。
- 所有主按钮最小高度 44，objectName primaryBtn。运行中：被点的按钮变 `取消`，其他 4 个按钮禁用；再点取消按钮 → 设置取消标志，状态 `正在取消…`。

## 设置（注册表 HKCU\Software\KAIP\Pdf2Img，REG_SZ 字符串，随改随存）
- 键：input_dir, output_dir, dpi, crop_enabled(1/0), office_type(int index), ocr_enabled(1/0), last_tab, img_mode(int index), img_fmt(int index), pdftool_type(int index), split_group(int), pdf_pwd。
- 规则：kw_count=N；kw_name_i / kw_top_i / kw_bottom_i（i=0..N-1，top/bottom 为整数百分比，默认 0/100）。
- 启动加载：input/output 文本；dpi 匹配 DPI_OPTIONS 值；crop_enabled；rules；office_type；ocr_enabled；last_tab；img_mode/img_fmt/pdftool_type/split_group/pdf_pwd；并触发 office/image/pdftool 的联动（OCR 仅 index 0/1 可用、图片 fmt 仅 mode 0 可用、密码仅 encrypt/decrypt 可用、组大小仅 split_group 可用）。
- 关闭窗口兜底保存 input_dir/output_dir/dpi/rules/pdf_pwd/split_group；有任务时先取消。

## Tab1 PDF 转图片
- 顶行：`图片清晰度：` + DPI 下拉（DPI_OPTIONS）；`关键词设置` 按钮；`范围裁切` 按钮；右侧 `启用关键字裁剪` checkbox。
- 使用说明卡（三条）：① 点击“关键词设置”：添加 / 删除 / 重命名发票文件名关键字（如“增值税电子发票”）。② 点击“范围裁切”：为每个关键字拖动红 / 绿边界线，设置专属保留范围。③ 转换前勾选“启用关键字裁剪”：文件名含关键字的 PDF 只输出保留区域，未匹配到任何关键字的 PDF 将整页输出。
- 按钮 `开始转换`。
- 点击开始：校验目录（见下）→ find_pdfs → 空则警告 `输入文件夹中没有找到 PDF 文件` → busy → progress 0、status `正在准备…`、清日志 → 日志 `开始转换：{n} 个 PDF，清晰度 {dpi} DPI，输出目录：{out}`；若启用裁剪且有规则：`已启用裁剪规则：{n} 条`。
- 日志逐文件：`▸ 转换 {name}  [关键字裁剪 {top}%–{bottom}%]` 或 `  [整页输出]`；`  ✔ 完成 {n} 张 → {first_image_basename} 等`；失败 `  ✘ 失败：{err}`（并把该文件总页数计入 done_pages）。结束 `✅ 转换结束：{ok}/{n} 个文件，共 {m} 张图片，耗时 {sec:.1f} 秒`。
- 进度 text：`{idx}/{n}  {name}  ·  第 {done}/{total} 页`，pct=int(done_pages/max(total_pages,1)*100)。
- 完成：status `完成：{ok} 个文件，共 {m} 张图片`，progress 100，弹 `转换完成`：`转换完成！\n成功：{ok} 个文件，共 {m} 张图片\n输出目录：{out}`，随后打开输出目录。
- 裁剪规则匹配：文件名 stem 含 keyword（按规则顺序第一个）→ (top,bottom)，否则整页。裁剪用页面 rect 高度百分比（保留 top%~bottom% 的垂直带）。

## Tab2 PDF ↔ Word/Excel
- 顶行：`转换类型：` + OFFICE_TYPES 下拉；右侧 checkbox `OCR 识别扫描件（勾选后即使有文字层也走 OCR）`。
- 使用说明卡随类型切换（OFFICE_HINTS，原文见原 main_window.py:46-60）。
- 按钮 `开始转换`。开始日志：`开始转换：{n} 个文件，类型：{OFFICE_TYPES[idx].0}`；busy。
- pdf2word/pdf2excel：找 pdf；空则警告 `输入文件夹中没有找到 PDF 文件`。word2pdf/excel2pdf：找 office 文件；空则警告 `输入文件夹中没有找到 Word 文件（.docx/.doc）` / `输入文件夹中没有找到 Excel 文件（.xlsx/.xls）`。
- 日志：pdf→word `▸ 转换 {name} → Word`、`  ✔ 完成 → {outname}（{mode}）`；pdf→excel 同理 `→ Excel`；失败 `  ✘ 失败：{err}`；结束 `✅ 转换结束：{ok}/{n} 个文件，耗时 {sec:.1f} 秒`。
- 进度 text：`{idx}/{n}  {name}  ·  第 {done}/{total} 页`。
- office→pdf：`开始调用 Microsoft Office 导出 {total} 个文件…`；每个成功 `  ✔ {basename}`；失败 `  ✘ 失败：{err}`；进度 text `正在导出 {done}/{n}`；mode 固定 `Office 导出`。
- 完成：status `完成：{ok} 个文件`，弹 `转换完成`：`转换完成！\n成功：{ok} 个文件（{mode}）\n输出目录：{out}`，打开输出目录。
- 取消：pdf 转出在每页前检查，遇到 _Cancelled → 日志 `⚠ 已取消任务`，finished_ok(0, `已取消`)。

## Tab3 合并 PDF
- 说明卡：`将输入文件夹中的所有 PDF 按文件名顺序合并为一个 PDF 文件：\n• 支持数字自然排序（发票1、发票2、发票10 会按正确顺序合并）\n• 输出到输出文件夹，文件名自动带时间戳，如：合并_20260810_153000.pdf`。
- 按钮 `开始合并`。校验：无 pdf → `输入文件夹中没有找到 PDF 文件`；少于 2 个 → `至少需要 2 个 PDF 文件才能合并`。
- 输出路径 `{out_dir}\合并_{YYYYMMDD_HHMMSS}.pdf`；日志 `开始合并 {n} 个文件 → {out_path}`；每文件 `  + {name}`；进度 `正在合并 {done}/{n}：{fname}`；结束 `✅ 合并完成：共 {pages} 页，耗时 {sec:.1f} 秒`。
- 完成 status `合并完成：共 {pages} 页`；弹 `合并完成`：`合并完成！共 {pages} 页\n输出文件：{out_path}`；打开输出目录（out_path 的 dirname）。

## Tab4 图片工具
- 顶行：`操作：` 下拉（`图片批量格式转换`→convert、`图片合并为 PDF`→merge）；`目标格式：` 下拉（OUT_FORMATS 大写显示：PNG/JPG/WEBP/BMP/TIFF/GIF）；仅 convert 可用。
- 使用说明（IMAGE_HINTS，原文 main_window.py:475-483）。按钮 `开始处理`。
- 开始日志：`开始处理：{n} 张图片，操作：{action}`，action=`图片合并为 PDF` 或 `图片批量格式转换 → {fmt}`；空图警告 `输入文件夹中没有找到图片文件`。
- convert 日志：`开始转换 {n} 张图片 → {fmt}…`；每张成功 `  ✔ {fname}`（fname 是输入文件名 basename）；失败 `  ✘ 失败：{err}`；结束 `✅ 转换结束：{ok}/{n} 张，耗时 {sec:.1f} 秒`；进度 `正在转换 {done}/{n}：{fname}`。完成 status `完成：{ok} 个文件（{fmt} 格式）`，弹 `处理完成`：`处理完成！\n成功：{ok} 个文件（{fmt} 格式）\n输出目录：{out}`。
- merge 日志：`开始合并 {n} 张图片 → PDF…`；每张 `  + {fname}`；进度 `正在合并 {done}/{n}：{fname}`；结束 `✅ 合并完成：{pages} 页，耗时 {sec:.1f} 秒`；完成 status `完成：{pages} 个文件（{out_path}）`，弹 `处理完成`：`处理完成！\n成功：{pages} 个文件（{out_path}）\n输出目录：{out}`。

## Tab5 PDF 工具
- 顶行：`操作：` 下拉：split `拆分 PDF（逐页）`、split_group `拆分 PDF（每 N 页一组）`、encrypt `加密 PDF（AES-256）`、decrypt `解密 PDF`、txt `PDF 转 TXT`；`每组合并页数：` spin 2..100 默认5；`密码：` 密码框（placeholder `加密/解密用（可留空）`，宽160）。
- 使用说明（PDFTOOL_HINTS，原文 main_window.py:484-501）。按钮 `开始处理`。
- 校验：无 pdf → `输入文件夹中没有找到 PDF 文件`；encrypt/decrypt 密码空 → `请先输入密码`；保存 pdf_pwd/split_group。
- 开始日志：`开始处理：{n} 个 PDF，操作：{names[kind]}`；names split=拆分 PDF, encrypt=加密 PDF, decrypt=解密 PDF, txt=PDF 转 TXT。
- split：`▸ 拆分 {name}（逐页）` 或 `▸ 拆分 {name}（每 {g} 页一组）`；`  ✔ 生成 {n} 个文件`；进度 `{idx}/{n}  {name}  ·  {done}/{n}`。
- encrypt：`▸ 加密 {name}（AES-256）`、`  ✔ 完成 → {stem}_加密.pdf`；decrypt：`▸ 解密 {name}`、`  ✔ 完成 → {stem}_解密.pdf`；密码空逐文件日志 `  ✘ {name}：未设置密码，跳过`。
- txt：`▸ 提取文字 {name} → TXT`；chars==0 → `  ⚠ {name} 未提取到文字（可能为扫描件，请用「PDF ↔ Word/Excel」的 OCR 功能）`；否则 `  ✔ 完成 → {stem}.txt（{chars} 字符）`。进度 `{idx}/{n}  {name}  ·  {done}/{n} 页`。
- 结束 `✅ 处理结束：{ok}/{n} 个文件，耗时 {sec:.1f} 秒`；完成 status `完成：{ok} 个文件`；弹 `处理完成`：`处理完成！\n成功：{ok} 个文件\n输出目录：{out}`；打开输出目录。

## 校验/对话框
- `_check_dirs`：输入空或不存在 → `请先选择有效的输入文件夹（存放待处理文件的目录）`；输出空 → `请先选择输出文件夹`；创建失败 → `无法创建输出文件夹：{e}`。警告标题 `提示`。
- 完成弹窗标题：转换完成/合并完成/处理完成/转换完成；失败弹窗标题 `处理失败`，内容错误文本，status `处理失败`。
- 原版完成弹窗点 OK 后 os.startfile(输出目录)。

## 关键词设置对话框（KeywordDialog 480x440，min 400x380）
- 标题 `关键词设置`。列表每项显示 `{name}   ({top}% – {bottom}%)`，可重命名（改名后截掉 `   (` 之后部分；重名则拒绝并恢复；空名恢复；写日志 `关键字已重命名：{old} → {new}` 并保存）。
- 按钮 `＋ 添加关键字`（弹出输入框，标题 `添加关键字`，提示 `输入发票文件名关键字：\n（如“增值税电子发票”“数电票”“发票”）`）；空名忽略；重名警告 `关键字“{name}”已存在`；添加 (name,0,100)，日志 `已添加关键字：{name}（默认整页输出）`。
- `删除`（确认 `确定删除关键字“{name}”及其裁剪范围吗？`）；无选中提示 `请先在列表中选择要删除的关键字`；删除后日志 `已删除关键字：{name}`。
- `关闭`。提示文字 `提示：添加关键字（如“增值税电子发票”）后，点击主窗口的\n“范围裁切”按钮，为该关键字设置专属的保留范围。`

## 范围裁切对话框（CropDialog 640x800，min 500x640）
- 标题 `范围裁切`；`关键字：` 下拉 + `刷新列表`；A4 预览（可拖上下边界）；`上边界` [spin 0..100] `%   下边界` [spin] `%` + `重置（整页）`；提示 `当前关键字：{name}（保留 {bottom-top}% 高度）`；`关闭`。
- 无关键字时禁用并提示 `暂无关键字：请先在“关键词设置”中添加`。
- 预览：A4 比例 210:297，白底圆角，页面边框 #C9D4E4；裁掉区遮罩 rgba(23,32,47,118)；保留区 rgba(59,130,246,46) 高亮 + 蓝色虚线边框；上边界线 #EF4444（标签 `上边界 {pct}%`），下边界线 #10B981（`下边界 {pct}%`），两端白色圆形手柄半径 6，命中容差 12px；中间文字 `保留区域 {keep:.0f}%（拖动红色/绿色边界线调整）`（#3B82F6）。
- 拖拽：上边界 pct=min(pct, bottom-1)；下边界 pct=max(pct, top+1)；拖动中只更新 spin；松手保存。spin 改变且 bottom>top 时更新预览并保存。重置 → (0,100) 并保存。
- 保存规则立即写注册表。

## 引擎语义（Rust 需对齐）
- natural sort：按数字块/小写文本块交替比较（Python `natural_key`）。
- PDF→图片：{stem}_第{pno:03}页.png；DPI matrix = dpi/72；crop=(top%,bottom%) 用页面高度百分比。
- 拆分：逐页 `{stem}_第{start+1:03}页.pdf`；分组 `{stem}_第{start+1:03}-{end:03}页.pdf`（end 为 1-based 末页号）。
- 加密：AES-256，user_pw=owner_pw=password，输出 `{stem}_加密.pdf`；解密：输出 `{stem}_解密.pdf`，密码错 `密码错误，无法解密（请检查密码是否正确）`；解密去密码。
- TXT：每页 `----- 第 {pno} 页 -----` + 页面文字（strip 后非空才加）；utf-8；返回字符数；输出 `{stem}.txt`。
- 图片：输出同 stem + 目标扩展名（png/jpg/webp/bmp/tiff/gif）；动图取第一帧；EXIF 转置；JPG/BMP 透明→白底 RGB；GIF→P；WEBP quality=92。图片→PDF：页宽=px*72/96，宽>595 时按 595 等比缩放；每图一页；输出 `图片合并_{YYYYMMDD_HHMMSS}.pdf`。
- office_engine 细节见 core/office_engine.py（pdf2docx 版面还原、RapidOCR、find_tables 表格提取、COM 导出）——由 Python 后端复用原代码。

## 已调研的 Rust crate API（lopdf 0.48.0）
- `lopdf = "0.48.0"` 有 encryption 模块。`use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter}; use lopdf::{Document, EncryptionState, EncryptionVersion, Permissions};`
- AES-256 加密：`let cf: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter); let state = EncryptionState::try_from(EncryptionVersion::V5 { encrypt_metadata: true, crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), cf)]), file_encryption_key: &key32, stream_filter: b"StdCF".to_vec(), string_filter: b"StdCF".to_vec(), owner_password, user_password, permissions })?; doc.encrypt(&state)?; doc.save(out)?;`（V5 即 AES-256 / R6；key 32 随机字节）。`Permissions` 有 Default + 方法（见 encryption.rs:115-140）。
- 解密：`Document::load_with_options(path, LoadOptions::with_password(pwd))` 或 load 后 `doc.decrypt(pwd)`；错误密码时 load 返回错误（Error 变体含 InvalidPassword 之类）；用 `doc.is_encrypted()` 判断。`doc.decrypt(password)` 后 `doc.save(out)` 得无密码文件。
- `doc.get_pages() -> BTreeMap<u32,ObjectId>`；`doc.delete_pages(&[u32])`；`doc.prune_objects()`；`doc.compress()`；`doc.renumber_objects_with(start)`；`doc.traverse_objects(f)`；`doc.new_object_id()`；`doc.add_object(obj)`；`doc.trailer.set("Root", id)`；`Document::with_version("1.5")`。
- 合并：把每个源 doc renumber 到不冲突的 id 后把 objects 合进新 doc，收集 page ids，对每页 materialize 继承属性（MediaBox/CropBox/Rotate/Resources），把 Parent 改成新 Pages 节点，写 Kids/Count、Catalog/Root。参考 examples/merge.rs 的 materialize_page_attributes + inherited_page_attribute（沿 Parent 链）。
- 拆分可用 `doc.clone()` + `delete_pages(不要的页号)` + save（或 prune）。