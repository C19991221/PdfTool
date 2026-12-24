# -*- coding: utf-8 -*-
"""PDF ↔ Word/Excel 转换后端（JSON Lines 协议）。

由 Rust 端（src/office.rs）以子进程方式启动：
  stdin  ← 一行 JSON 请求
  stdout → 逐行 JSON 事件（log / progress / done / failed）
  stderr → 诊断日志（库的 print / logging 全部重定向到这里）

逻辑照搬原版 core/office_engine.py（pdf2docx 版面还原、RapidOCR、find_tables
表格提取、win32com COM 导出）与 core/workers.py 的 OfficeConvertWorker 编排。
脚本自包含（不依赖原版 core 包），可被 PyInstaller 打成单文件 exe。
"""
from __future__ import annotations

import json
import logging
import os
import re
import sys
import time
import traceback
from pathlib import Path


# ---------------------------------------------------------------------------
# 协议流：stdout 只允许出现协议 JSON；其它一切（print / logging / 原生输出）→ stderr
# ---------------------------------------------------------------------------
_proto = None


def _setup_protocol_streams():
    """保存协议输出流，并把 sys.stdout / 文件描述符 1 重定向到 stderr。"""
    global _proto
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace", newline="\n")
        except Exception:
            pass
    try:
        sys.stdout.flush()
    except Exception:
        pass
    try:
        # 先用 dup 保存真正的 stdout 管道，再把 fd 1 指向 stderr（防 C 扩展直接写 fd 1）
        _proto = os.fdopen(os.dup(sys.stdout.fileno()), "w",
                           encoding="utf-8", errors="replace", newline="\n")
        os.dup2(sys.stderr.fileno(), sys.stdout.fileno())
    except Exception:
        _proto = sys.stdout
    # 之后 Python 层任何 print(...) 都落到 stderr
    sys.stdout = sys.stderr
    try:
        sys.__stdout__ = sys.stderr
    except Exception:
        pass


def _emit(obj):
    """向真正的 stdout 写一行 JSON（ensure_ascii=False + 立即 flush）。"""
    proto = _proto
    if proto is None:
        return
    try:
        proto.write(json.dumps(obj, ensure_ascii=False) + "\n")
        proto.flush()
    except Exception:
        pass


def _log(text):
    _emit({"type": "log", "text": text})


def _progress(pct, text):
    _emit({"type": "progress", "pct": int(pct), "text": text})


# ---------------------------------------------------------------------------
# 重型依赖（延迟到读取请求、建立协议流之后再导入）
# ---------------------------------------------------------------------------
fitz = None
Pdf2DocxConverter = None
Document = None
qn = None
Pt = None
Workbook = None
rapidocr_onnxruntime = None
win32com = None
_ocr_engine = None
_modules_loaded = False


def _load_modules():
    """等价于原版 office_engine.py 顶部的 import 段。"""
    global _modules_loaded, fitz, Pdf2DocxConverter, Document, qn, Pt, Workbook
    global rapidocr_onnxruntime, win32com
    if _modules_loaded:
        return
    try:
        import pymupdf as _fitz
    except ImportError:
        import fitz as _fitz
    fitz = _fitz

    logging.getLogger("pdf2docx").setLevel(logging.WARNING)
    logging.getLogger("fitz").setLevel(logging.WARNING)

    from pdf2docx import Converter as _Pdf2DocxConverter
    from docx import Document as _Document
    from docx.oxml.ns import qn as _qn
    from docx.shared import Pt as _Pt
    from openpyxl import Workbook as _Workbook

    Pdf2DocxConverter = _Pdf2DocxConverter
    Document = _Document
    qn = _qn
    Pt = _Pt
    Workbook = _Workbook

    # pdf2docx import 时会把根 logger 设为 INFO（basicConfig），此处压回 WARNING
    logging.getLogger().setLevel(logging.WARNING)

    try:
        import rapidocr_onnxruntime as _rapidocr_onnxruntime
        rapidocr_onnxruntime = _rapidocr_onnxruntime
    except ImportError:
        rapidocr_onnxruntime = None

    try:
        import win32com.client as _win32com_client  # noqa: F401
        import importlib
        win32com = importlib.import_module("win32com")
    except ImportError:
        win32com = None

    _modules_loaded = True


DOC_EXTS = (".docx", ".doc")
XLS_EXTS = (".xlsx", ".xls")


class _Cancelled(Exception):
    """任务取消标志。"""


class _CancelState:
    """取消标志：Rust 在用户点取消后创建 cancel_file（空文件）；等价原版 self._cancel。"""

    def __init__(self, cancel_file):
        self.cancel_file = cancel_file or ""
        self.triggered = False

    def __call__(self):
        if not self.triggered and self.cancel_file and os.path.exists(self.cancel_file):
            self.triggered = True
        return self.triggered


# ============================================================
# OCR 基础（扫描件识别）——照搬 core/office_engine.py
# ============================================================
def _get_ocr():
    """惰性创建 RapidOCR 引擎（首次调用才加载模型）。"""
    global _ocr_engine
    if _ocr_engine is None:
        if rapidocr_onnxruntime is None:
            raise RuntimeError("未安装 rapidocr-onnxruntime，无法识别扫描件")
        _ocr_engine = rapidocr_onnxruntime.RapidOCR()
    return _ocr_engine


def _has_text_layer(pdf_path: str, threshold: int = 10) -> bool:
    """判断 PDF 是否含有效文字层（总字符数 < threshold 视为扫描件）。"""
    total = 0
    with fitz.open(pdf_path) as doc:
        for page in doc:
            total += len(page.get_text().strip())
            if total >= threshold:
                return True
    return False


def _ocr_page_lines(page, zoom: float = 3.0) -> list:
    """渲染页面为图片并 OCR，返回按阅读顺序排列的文本行列表。"""
    pix = page.get_pixmap(matrix=fitz.Matrix(zoom, zoom), alpha=False)
    result, _ = _get_ocr()(pix.tobytes("png"))
    items = []
    for box, text, _conf in (result or []):
        ys = [p[1] for p in box]
        xs = [p[0] for p in box]
        items.append((min(ys), min(xs), text))
    items.sort(key=lambda t: (t[0] // 24, t[1]))
    return [t[2] for t in items]


# ============================================================
# PDF → Word
# ============================================================
def pdf_to_word(pdf_path: str, out_path: str, use_ocr: bool = False,
                progress_cb=None, cancel_cb=None) -> str:
    """PDF → docx，返回转换模式说明（'版面还原' / 'OCR 识别'）。"""
    if use_ocr or not _has_text_layer(pdf_path):
        return _pdf_to_word_ocr(pdf_path, out_path, progress_cb, cancel_cb)
    cv = Pdf2DocxConverter(pdf_path)
    try:
        cv.convert(out_path)
    finally:
        cv.close()
    return "版面还原"


def _pdf_to_word_ocr(pdf_path, out_path, progress_cb, cancel_cb):
    doc = fitz.open(pdf_path)
    docx = Document()
    try:
        _set_docx_cn_font(docx)
        total = doc.page_count
        for pno, page in enumerate(doc, 1):
            if cancel_cb and cancel_cb():
                raise _Cancelled()
            lines = _ocr_page_lines(page)
            if pno > 1:
                docx.add_page_break()
            for line in lines:
                docx.add_paragraph(line)
            if progress_cb:
                progress_cb(pno, total)
    finally:
        doc.close()
    docx.save(out_path)
    return "OCR 识别"


def _set_docx_cn_font(docx):
    """默认中文字体，避免 OCR 结果在 Word 中回退成不易读的字体。"""
    style = docx.styles["Normal"]
    style.font.name = "Microsoft YaHei"
    style.font.size = Pt(10.5)
    style.element.get_or_add_rPr().rFonts.set(qn("w:eastAsia"), "微软雅黑")


# ============================================================
# PDF → Excel
# ============================================================
def pdf_to_excel(pdf_path: str, out_path: str, use_ocr: bool = False,
                 progress_cb=None, cancel_cb=None) -> str:
    """PDF → xlsx，每页一个工作表，返回转换模式说明。"""
    with fitz.open(pdf_path) as doc:
        use_ocr = use_ocr or not _has_text_layer(pdf_path)
        wb = Workbook()
        wb.remove(wb.active)
        total = doc.page_count
        for pno, page in enumerate(doc, 1):
            if cancel_cb and cancel_cb():
                raise _Cancelled()
            ws = wb.create_sheet(f"第{pno}页")
            if use_ocr:
                for line in _ocr_page_lines(page):
                    ws.append([line])
            else:
                _write_text_and_tables(ws, page)
            if progress_cb:
                progress_cb(pno, total)
    wb.save(out_path)
    return "OCR 识别" if use_ocr else "表格+文本"


def _write_text_and_tables(ws, page):
    """文字型页面：表格区域还原为单元格，表格外文本按行输出，空行分隔。"""
    tables = page.find_tables()
    tboxes = []
    blocks = []
    for t in tables.tables:
        bbox = fitz.Rect(t.bbox)
        tboxes.append(bbox)
        blocks.append((bbox.y0, "table", t.extract()))

    # 表格外的单词（以单词中心点是否落在表格内判断）
    outside = []
    for w in page.get_text("words"):
        x0, y0, x1, y1, text = w[0], w[1], w[2], w[3], w[4]
        cx, cy = (x0 + x1) / 2, (y0 + y1) / 2
        if not any(b.contains(fitz.Point(cx, cy)) for b in tboxes):
            outside.append((x0, y0, text))

    # 按 y 坐标聚类为文本行
    outside.sort(key=lambda t: (t[1], t[0]))
    cur_y, cur = None, []
    for x0, y0, text in outside:
        if cur_y is None or abs(y0 - cur_y) <= 5:
            cur_y = y0 if cur_y is None else cur_y
            cur.append((x0, text))
        else:
            blocks.append((cur_y, "text", [t for _, t in sorted(cur)]))
            cur, cur_y = [(x0, text)], y0
    if cur:
        blocks.append((cur_y, "text", [t for _, t in sorted(cur)]))

    # 按 y 合并输出（块间距大时插空行）
    blocks.sort(key=lambda b: b[0])
    last_y = None
    for y0, kind, data in blocks:
        if last_y is not None and y0 - last_y > 8:
            ws.append([])
        last_y = y0
        if kind == "table":
            for row in data:
                ws.append([_clean_cell(c) for c in row])
        else:
            ws.append(data)


def _clean_cell(v) -> str:
    if v is None:
        return ""
    return " ".join(str(v).split())


# ============================================================
# Word / Excel → PDF（Office COM）——照搬 core/office_engine.py
# ============================================================
def office_to_pdf(files, out_dir: str, kind: str, progress_cb=None,
                  cancel_cb=None) -> tuple:
    """批量 Word/Excel → PDF，返回 (成功数, 错误信息列表)。

    kind: 'word'（.docx/.doc）或 'excel'（.xlsx/.xls）
    """
    if win32com is None:
        raise RuntimeError("未安装 pywin32，无法调用 Microsoft Office")
    app = win32com.client.DispatchEx(
        "Word.Application" if kind == "word" else "Excel.Application")
    app.Visible = False
    ok = 0
    errors = []
    try:
        app.DisplayAlerts = False
        for idx, src in enumerate(files, 1):
            if cancel_cb and cancel_cb():
                break
            try:
                out = os.path.join(out_dir, Path(src).stem + ".pdf")
                if kind == "word":
                    doc = app.Documents.Open(str(Path(src).resolve()))
                    try:
                        doc.ExportAsFixedFormat(str(Path(out).resolve()), 17)
                    finally:
                        doc.Close(False)
                else:
                    doc = app.Workbooks.Open(str(Path(src).resolve()))
                    try:
                        doc.ExportAsFixedFormat(0, str(Path(out).resolve()))
                    finally:
                        doc.Close(False)
                ok += 1
            except Exception as exc:
                errors.append(f"{os.path.basename(src)}：{exc}")
            if progress_cb:
                progress_cb(idx, len(files))
    finally:
        try:
            app.Quit()
        except Exception:
            pass
    return ok, errors


# ============================================================
# 文件扫描（原版 core/office_engine.py find_office_files + pdf_engine.natural_key）
# ============================================================
def natural_key(name: str):
    """自然排序键，使 '发票2' 排在 '发票10' 之前。"""
    return [int(t) if t.isdigit() else t.lower() for t in re.split(r"(\d+)", name)]


def find_office_files(input_dir: str, kind: str) -> list:
    """扫描目录下的 Word/Excel 文件（递归），按自然顺序排序。"""
    exts = DOC_EXTS if kind == "word" else XLS_EXTS
    files = []
    for root, _dirs, fs in os.walk(input_dir):
        for f in fs:
            if f.lower().endswith(exts):
                files.append(os.path.join(root, f))
    files.sort(key=lambda p: natural_key(os.path.basename(p)))
    return files


def count_total_pages(pdf_paths) -> int:
    """统计多个 PDF 的总页数（用于进度条）——同 core/pdf_engine.py。"""
    total = 0
    for p in pdf_paths:
        try:
            with fitz.open(p) as doc:
                total += doc.page_count
        except Exception:
            continue
    return total


# ============================================================
# OfficeConvertWorker.run() 编排（core/workers.py:93-166）
# ============================================================
def _run_pdf_out(files, out_dir, kind, use_ocr, cancel):
    """PDF → Word / Excel：逐文件转换，页级进度。"""
    pdfs = [f for f in files if f.lower().endswith(".pdf")]
    total_pages = count_total_pages(pdfs)
    done_pages = 0
    ok = 0
    mode = ""
    for idx, f in enumerate(files, 1):
        if cancel():
            raise _Cancelled()
        name = os.path.basename(f)
        out = os.path.join(out_dir, Path(f).stem +
                           (".docx" if kind == "pdf2word" else ".xlsx"))
        try:

            def _cb(done, total):
                nonlocal done_pages
                done_pages += 1
                pct = int(done_pages / max(total_pages, 1) * 100)
                _progress(pct, f"{idx}/{len(files)}  {name}  ·  第 {done}/{total} 页")

            if kind == "pdf2word":
                _log(f"▸ 转换 {name} → Word")
                mode = pdf_to_word(f, out, use_ocr, _cb, cancel)
                _log(f"  ✔ 完成 → {os.path.basename(out)}（{mode}）")
            else:
                _log(f"▸ 转换 {name} → Excel")
                mode = pdf_to_excel(f, out, use_ocr, _cb, cancel)
                _log(f"  ✔ 完成 → {os.path.basename(out)}（{mode}）")
            ok += 1
        except _Cancelled:
            # 契约：取消 → 交给 run 的统一出口发「⚠ 已取消任务」+ done(0, 已取消, true)
            raise
        except Exception as exc:
            _log(f"  ✘ 失败：{exc}")
    return ok, mode


def _run_office_out(files, out_dir, kind, cancel):
    """Word / Excel → PDF：Office COM 批量导出。"""
    total = len(files)

    def _cb(done, n):
        pct = int(done / max(total, 1) * 100)
        _progress(pct, f"正在导出 {done}/{n}")
        _log(f"  ✔ {os.path.basename(files[done - 1])}")

    com_kind = "word" if kind == "word2pdf" else "excel"
    _log(f"开始调用 Microsoft Office 导出 {total} 个文件…")
    ok, errors = office_to_pdf(files, out_dir, com_kind,
                               progress_cb=_cb, cancel_cb=cancel)
    for err in errors:
        _log(f"  ✘ 失败：{err}")
    return ok, "Office 导出"


def run_request(req) -> None:
    """处理一条请求，按 OfficeConvertWorker.run() 的顺序发事件。"""
    kind = req.get("kind")
    files = [str(f) for f in (req.get("files") or [])]
    out_dir = str(req.get("out_dir") or "")
    use_ocr = bool(req.get("use_ocr", False))
    cancel = _CancelState(str(req.get("cancel_file") or ""))
    start = time.time()

    try:
        if kind not in ("pdf2word", "pdf2excel", "word2pdf", "excel2pdf"):
            raise RuntimeError(f"未知的转换类型：{kind}")
        if out_dir:
            try:
                os.makedirs(out_dir, exist_ok=True)
            except Exception as exc:
                raise RuntimeError(f"无法创建输出文件夹：{exc}")
        if kind in ("pdf2word", "pdf2excel"):
            ok, mode = _run_pdf_out(files, out_dir, kind, use_ocr, cancel)
        else:
            ok, mode = _run_office_out(files, out_dir, kind, cancel)
    except _Cancelled:
        _log("⚠ 已取消任务")
        _emit({"type": "done", "ok": 0, "mode": "已取消", "cancelled": True})
        return
    except Exception as exc:
        traceback.print_exc()
        _emit({"type": "failed", "message": str(exc)})
        return

    _log(f"✅ 转换结束：{ok}/{len(files)} 个文件，耗时 {time.time() - start:.1f} 秒")
    _emit({"type": "done", "ok": ok, "mode": mode, "cancelled": bool(cancel.triggered)})


def main(argv=None) -> int:
    """入口：stdin 读一行 JSON 请求 → stdout 逐行事件。"""
    _setup_protocol_streams()
    try:
        raw = sys.stdin.buffer.readline() if sys.stdin is not None else b""
    except Exception:
        raw = b""
    if not raw.strip():
        _emit({"type": "failed", "message": "未收到请求（stdin 为空）"})
        return 0
    try:
        req = json.loads(raw.decode("utf-8-sig"))
        if not isinstance(req, dict):
            raise ValueError("请求必须是 JSON 对象")
    except Exception as exc:
        _emit({"type": "failed", "message": f"请求 JSON 无法解析：{exc}"})
        return 0

    try:
        _load_modules()
    except Exception as exc:
        traceback.print_exc()
        _emit({"type": "failed", "message": f"加载转换引擎失败：{exc}"})
        return 0

    try:
        run_request(req)
    except Exception as exc:
        traceback.print_exc()
        _emit({"type": "failed", "message": str(exc)})
    return 0


if __name__ == "__main__":
    sys.exit(main())
