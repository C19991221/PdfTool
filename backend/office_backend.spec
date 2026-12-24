# -*- mode: python ; coding: utf-8 -*-
# office_backend.exe：Rust 版 PdfTool 的 Office 转换后端（PyInstaller onedir）。
# 由 build.ps1 -RebuildBackend 调用；产物放到 build/backend-dist/office_backend/。
import os

from PyInstaller.utils.hooks import collect_all

datas = []
binaries = []
hiddenimports = [
    'docx', 'docx.oxml.ns', 'docx.shared',
    'openpyxl', 'openpyxl.cell._writer',
    'win32com', 'win32com.client', 'win32com.server', 'pythoncom', 'pywintypes',
    'numpy', 'cv2', 'onnxruntime', 'shapely', 'lxml', 'yaml',
]
for pkg in ('pymupdf', 'pdf2docx', 'rapidocr_onnxruntime', 'PIL'):
    t = collect_all(pkg)
    datas += t[0]; binaries += t[1]; hiddenimports += t[2]

a = Analysis(
    ['office_backend.py'],
    pathex=[],
    binaries=binaries,
    datas=datas,
    hiddenimports=hiddenimports,
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    excludes=[],
    noarchive=False,
    optimize=0,
)
# 关键：不要打包 Python 自带的旧版 VC 运行库（14.16）。onnxruntime 1.32 需要新版运行库，
# 旧版会让 `import onnxruntime` 直接 0xC0000005 崩溃。排除后改用系统运行库（build.ps1
# 会把 System32 里的新版 VC 运行库拷到 _internal 里做 app-local 部署）。
_VC_RUNTIME = {'msvcp140.dll', 'msvcp140_1.dll', 'vcruntime140.dll', 'vcruntime140_1.dll'}
a.binaries = [b for b in a.binaries if os.path.basename(b[0]).lower() not in _VC_RUNTIME]

pyz = PYZ(a.pure)

exe = EXE(
    pyz,
    a.scripts,
    [],
    exclude_binaries=True,
    name='office_backend',
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=False,
    console=True,          # 必须 console=True：协议走 stdin/stdout 管道，窗口由 Rust 端 CREATE_NO_WINDOW 隐藏
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch=None,
    codesign_identity=None,
    entitlements_file=None,
)
coll = COLLECT(exe, a.binaries, a.datas, strip=False, upx=False, name='office_backend')
