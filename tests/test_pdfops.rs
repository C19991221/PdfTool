//! pdfops 模块集成测试：合并 / 拆分 / AES-256 加解密 / PDF→TXT。
//!
//! 输入一部分用 lopdf 现场构造（MediaBox / CropBox / Resources / Rotate 放在 Pages 根节点上，
//! 用来验证“继承属性”在合并/拆分后仍生效），一部分用 tests/fixtures 下随仓库提供的合成样例。
//! 输出再用 Python 的 PyMuPDF (fitz) 交叉验证：能正常打开、页序/页属性正确、AES-256 可认证。
//!
//! 运行前设置 PDFTOOL_PYTHON 指向装有 requirements.txt（及 PyMuPDF）的 Python；
//! 测试产物默认写到系统临时目录的 pdftool-rs-tests 下，可用 PDFTOOL_TEST_TMP 覆盖。
//! 运行：cargo test --release --test test_pdfops

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Once, OnceLock};

use lopdf::{dictionary, Document, Object, ObjectId, Stream};
use pdftool::pdfops::{decrypt_pdf, encrypt_pdf, merge_pdfs, pdf_to_txt, split_pdf};

fn tmp_root() -> PathBuf {
    std::env::var_os("PDFTOOL_TEST_TMP")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("pdftool-rs-tests"))
        .join("pdfops")
}

fn python_exe() -> PathBuf {
    if let Some(v) = std::env::var_os("PDFTOOL_PYTHON") {
        let p = PathBuf::from(v);
        if p.is_file() {
            return p;
        }
    }
    let local = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".venv")
        .join("Scripts")
        .join("python.exe");
    if local.is_file() {
        return local;
    }
    PathBuf::from("python")
}

fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(rel)
}

// ---------------------------------------------------------------------------
// 通用辅助
// ---------------------------------------------------------------------------

fn fresh_dir(name: &str) -> PathBuf {
    let dir = tmp_root().join(name);
    if dir.exists() {
        fs::remove_dir_all(&dir)
            .unwrap_or_else(|e| panic!("清理 {} 失败：{e}", dir.display()));
    }
    fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("创建 {} 失败：{e}", dir.display()));
    dir
}

/// 只设置一次 PDFTOOL_PDFIUM_DLL，指向项目自带的 pdfium。
fn init_pdfium() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let dll = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("pdfium")
            .join("bin")
            .join("pdfium.dll");
        assert!(dll.exists(), "找不到 pdfium DLL：{}", dll.display());
        std::env::set_var("PDFTOOL_PDFIUM_DLL", &dll);
    });
}

fn pdf_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            _ => out.push(ch),
        }
    }
    out
}

fn ints(vals: &[i64]) -> Object {
    Object::Array(vals.iter().map(|v| Object::Integer(*v)).collect())
}

/// 生成一个 texts.len() 页的 PDF：页面本身不带 MediaBox/CropBox/Resources/Rotate，
/// 这些属性全部放在 Pages 根节点上由页面继承（CropBox 仅当 crop 为 Some 时才设置）。
/// texts 里的空串表示该页没有文字（空白页）。
fn make_inherited_pdf(
    path: &Path,
    texts: &[&str],
    media: [i64; 4],
    crop: Option<[i64; 4]>,
    rotate: i64,
) {
    let mut doc = Document::with_version("1.7");
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });
    let pages_id = doc.new_object_id();
    let mut kids: Vec<Object> = Vec::new();
    for text in texts {
        let content = format!("BT /F1 24 Tf 40 100 Td ({}) Tj ET", pdf_escape(text));
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
        });
        kids.push(Object::Reference(page_id));
    }
    let mut pages = dictionary! {
        "Type" => "Pages",
        "Kids" => kids,
        "Count" => texts.len() as i64,
        "MediaBox" => ints(&media),
        "Rotate" => rotate,
    };
    if let Some(c) = crop {
        pages.set("CropBox", ints(&c));
    }
    pages.set("Resources", Object::Reference(resources_id));
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", Object::Reference(catalog_id));

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    doc.save(path)
        .unwrap_or_else(|e| panic!("写测试 PDF {} 失败：{e}", path.display()));
}

fn page_dict<'a>(doc: &'a Document, page_no: u32) -> &'a lopdf::Dictionary {
    let pages = doc.get_pages();
    let id = *pages
        .get(&page_no)
        .unwrap_or_else(|| panic!("缺少第 {page_no} 页"));
    doc.get_dictionary(id)
        .unwrap_or_else(|e| panic!("第 {page_no} 页不是字典：{e}"))
}

fn assert_ints(obj: &Object, expected: &[i64], what: &str) {
    let arr = obj
        .as_array()
        .unwrap_or_else(|e| panic!("{what} 不是数组：{e}"));
    let got: Vec<i64> = arr
        .iter()
        .map(|o| o.as_i64().unwrap_or_else(|e| panic!("{what} 含非整数：{e}")))
        .collect();
    assert_eq!(got, expected, "{what}");
}

fn json_f64_array(v: &serde_json::Value) -> Vec<f64> {
    v.as_array()
        .unwrap_or_else(|| panic!("不是 JSON 数组：{v}"))
        .iter()
        .map(|x| x.as_f64().unwrap_or_else(|| panic!("不是数字：{x}")))
        .collect()
}

fn assert_num_array(v: &serde_json::Value, expected: &[f64], what: &str) {
    let got = json_f64_array(v);
    assert_eq!(got.len(), expected.len(), "{what}：长度不符 {got:?}");
    for (i, (g, e)) in got.iter().zip(expected.iter()).enumerate() {
        assert!(
            (g - e).abs() < 1e-3,
            "{what}[{i}]：期望 {e}，实际 {g}（全部：{got:?}）"
        );
    }
}

// ---------------------------------------------------------------------------
// venv Python + PyMuPDF 交叉验证脚本
// ---------------------------------------------------------------------------

const FITZ_CHECK_PY: &str = r#"
import json
import sys
import warnings

warnings.filterwarnings("ignore")
import fitz


def page_info(p):
    return {
        "text": p.get_text("text").strip(),
        "rotation": int(p.rotation),
        "mediabox": [float(v) for v in p.mediabox],
        "cropbox": [float(v) for v in p.cropbox],
    }


def main():
    mode = sys.argv[1]
    if mode == "merge":
        doc = fitz.open(sys.argv[2])
        out = {
            "pages": doc.page_count,
            "needs_pass": bool(doc.needs_pass),
            "page_info": [page_info(p) for p in doc],
        }
    elif mode == "split":
        files = []
        for path in sys.argv[2:]:
            doc = fitz.open(path)
            files.append({
                "pages": doc.page_count,
                "texts": [p.get_text("text").strip() for p in doc],
                "mediaboxes": [[float(v) for v in p.mediabox] for p in doc],
                "rotations": [int(p.rotation) for p in doc],
            })
        out = {"files": files}
    elif mode == "encrypt":
        enc_path, dec_path, pw = sys.argv[2], sys.argv[3], sys.argv[4]
        enc = fitz.open(enc_path)
        r = {
            "enc_needs_pass": bool(enc.needs_pass),
            "enc_is_encrypted_before_auth": bool(enc.is_encrypted),
        }
        r["wrong_auth"] = int(enc.authenticate("definitely-wrong-password"))
        r["right_auth"] = int(enc.authenticate(pw))
        r["enc_is_encrypted_after_auth"] = bool(enc.is_encrypted)
        r["enc_pages"] = enc.page_count
        r["enc_texts"] = [p.get_text("text").strip() for p in enc]
        r["enc_encryption"] = (enc.metadata or {}).get("encryption")
        r["enc_permissions"] = int(enc.permissions)
        dec = fitz.open(dec_path)
        r["dec_needs_pass"] = bool(dec.needs_pass)
        r["dec_is_encrypted"] = bool(dec.is_encrypted)
        r["dec_pages"] = dec.page_count
        r["dec_texts"] = [p.get_text("text").strip() for p in dec]
        out = r
    else:
        raise SystemExit("unknown mode: " + mode)
    sys.stdout.write(json.dumps(out, ensure_ascii=False))


if __name__ == "__main__":
    main()
"#;

fn fitz_script() -> &'static Path {
    static SCRIPT: OnceLock<PathBuf> = OnceLock::new();
    SCRIPT.get_or_init(|| {
        let dir = tmp_root();
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("fitz_check.py");
        fs::write(&p, FITZ_CHECK_PY).unwrap_or_else(|e| panic!("写 fitz_check.py 失败：{e}"));
        p
    })
}

fn fitz_check(args: &[&str]) -> serde_json::Value {
    let python = python_exe();
    let mut cmd = Command::new(&python);
    cmd.arg("-X").arg("utf8").arg(fitz_script());
    for a in args {
        cmd.arg(a);
    }
    cmd.env("PYTHONUTF8", "1");
    let out = cmd
        .output()
        .unwrap_or_else(|e| {
            panic!("无法启动 Python（{}）：{e}；请设置 PDFTOOL_PYTHON 指向装有依赖的 Python", python.display())
        });
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "fitz 校验失败（exit={:?}）\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}",
        out.status.code()
    );
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("fitz 输出不是合法 JSON：{e}\n{stdout}"))
}

// ---------------------------------------------------------------------------
// 1) 合并：顺序 + 继承属性 + 新 Pages/Catalog 树
// ---------------------------------------------------------------------------

#[test]
fn merge_preserves_order_and_inherited_page_attributes() {
    init_pdfium();
    let dir = fresh_dir("merge");
    let a = dir.join("a.pdf");
    let b = dir.join("b.pdf");
    let c = dir.join("c.pdf");
    make_inherited_pdf(
        &a,
        &["Alpha one", "Alpha two"],
        [0, 0, 612, 792],
        Some([10, 20, 600, 780]),
        0,
    );
    make_inherited_pdf(&b, &["Beta one", "Beta two"], [0, 0, 300, 200], None, 90);
    make_inherited_pdf(&c, &["Gamma one"], [0, 0, 400, 400], None, 0);

    // 输出父目录不存在，应自动创建
    let out = dir.join("nested").join("merged.pdf");
    let paths = vec![a.clone(), b.clone(), c.clone()];
    let mut events: Vec<(usize, usize, String)> = Vec::new();
    let total = {
        let mut cb = |i: usize, n: usize, name: &str| events.push((i, n, name.to_string()));
        merge_pdfs(&paths, &out, &mut cb).expect("合并应成功")
    };
    assert_eq!(total, 5);
    assert_eq!(
        events,
        vec![
            (1, 3, "a.pdf".to_string()),
            (2, 3, "b.pdf".to_string()),
            (3, 3, "c.pdf".to_string()),
        ]
    );
    assert!(out.exists(), "合并输出不存在");

    // --- lopdf 层面：页面直接带上继承来的属性，Parent 指向新的 Pages 根 ---
    let doc = Document::load(&out).expect("合并结果应可被 lopdf 重新打开");
    assert!(!doc.is_encrypted());
    let pages = doc.get_pages();
    assert_eq!(pages.len(), 5);
    let expected: [([i64; 4], [i64; 4], i64); 5] = [
        ([0, 0, 612, 792], [10, 20, 600, 780], 0),
        ([0, 0, 612, 792], [10, 20, 600, 780], 0),
        ([0, 0, 300, 200], [0, 0, 300, 200], 90),
        ([0, 0, 300, 200], [0, 0, 300, 200], 90),
        ([0, 0, 400, 400], [0, 0, 400, 400], 0),
    ];
    let mut parent: Option<ObjectId> = None;
    for (i, (media, crop, rot)) in expected.iter().enumerate() {
        let pno = (i + 1) as u32;
        let dict = page_dict(&doc, pno);
        assert_ints(
            dict.get(b"MediaBox")
                .unwrap_or_else(|e| panic!("第 {pno} 页缺 MediaBox：{e}")),
            media,
            &format!("第 {pno} 页 MediaBox"),
        );
        assert_ints(
            dict.get(b"CropBox")
                .unwrap_or_else(|e| panic!("第 {pno} 页缺 CropBox：{e}")),
            crop,
            &format!("第 {pno} 页 CropBox"),
        );
        assert_eq!(
            dict.get(b"Rotate")
                .and_then(|o| o.as_i64())
                .unwrap_or(-999),
            *rot,
            "第 {pno} 页 Rotate"
        );
        // Resources 必须可解引用为含 Font 的字典（继承来的间接引用也有效）
        let res = dict
            .get(b"Resources")
            .unwrap_or_else(|e| panic!("第 {pno} 页缺 Resources：{e}"));
        let res = doc
            .dereference(res)
            .map(|(_, o)| o)
            .unwrap_or_else(|e| panic!("第 {pno} 页 Resources 无法解析：{e}"));
        let res_dict = res
            .as_dict()
            .unwrap_or_else(|e| panic!("第 {pno} 页 Resources 不是字典：{e}"));
        assert!(res_dict.get(b"Font").is_ok(), "第 {pno} 页 Resources 缺 Font");
        // Parent 指向同一个 Pages 根
        let pid = dict
            .get(b"Parent")
            .and_then(|o| o.as_reference())
            .unwrap_or_else(|e| panic!("第 {pno} 页缺 Parent：{e}"));
        assert_eq!(
            *parent.get_or_insert(pid),
            pid,
            "所有页面的 Parent 应指向同一个 Pages 根"
        );
    }
    let pages_id = parent.expect("应至少有一页");
    let pages_dict = doc.get_dictionary(pages_id).expect("Pages 根应为字典");
    assert_eq!(
        pages_dict.get(b"Type").and_then(|o| o.as_name()).unwrap(),
        b"Pages"
    );
    assert_eq!(
        pages_dict.get(b"Count").and_then(|o| o.as_i64()).unwrap(),
        5
    );
    let kids = pages_dict
        .get(b"Kids")
        .and_then(|o| o.as_array())
        .expect("Pages 根缺 Kids");
    assert_eq!(kids.len(), 5);
    let kid_ids: Vec<ObjectId> = kids.iter().map(|o| o.as_reference().unwrap()).collect();
    let page_ids: Vec<ObjectId> = pages.values().copied().collect();
    assert_eq!(kid_ids, page_ids, "Kids 顺序应与 get_pages 顺序一致");
    let root = doc
        .trailer
        .get(b"Root")
        .and_then(|o| o.as_reference())
        .expect("trailer 缺 Root");
    let catalog = doc.get_dictionary(root).expect("Catalog 应为字典");
    assert_eq!(
        catalog.get(b"Type").and_then(|o| o.as_name()).unwrap(),
        b"Catalog"
    );
    assert_eq!(
        catalog.get(b"Pages").and_then(|o| o.as_reference()).unwrap(),
        pages_id
    );

    // --- 文字顺序（pdfium）---
    let txt_out = dir.join("merged.txt");
    let cancel = AtomicBool::new(false);
    let mut txt_events: Vec<(usize, usize, String)> = Vec::new();
    let chars = {
        let mut cb = |i: usize, n: usize, s: &str| txt_events.push((i, n, s.to_string()));
        pdf_to_txt(&out, &txt_out, &mut cb, &cancel).expect("合并结果应能提取文字")
    };
    let txt = fs::read_to_string(&txt_out).unwrap();
    let order = ["Alpha one", "Alpha two", "Beta one", "Beta two", "Gamma one"];
    let mut last = 0usize;
    for needle in order {
        let pos = txt
            .find(needle)
            .unwrap_or_else(|| panic!("TXT 中找不到 {needle:?}：\n{txt}"));
        assert!(
            pos >= last,
            "文字顺序不对：{needle:?} 出现在 {pos}，上一页结束于 {last}"
        );
        last = pos + needle.len();
    }
    assert!(chars > 0);
    assert_eq!(txt_events.len(), 5);

    // --- fitz（PyMuPDF）交叉验证 ---
    let info = fitz_check(&["merge", out.to_str().unwrap()]);
    assert_eq!(info["pages"].as_u64().unwrap(), 5);
    assert!(!info["needs_pass"].as_bool().unwrap());
    let pages_info = info["page_info"].as_array().unwrap();
    assert_eq!(pages_info.len(), 5);
    let expected_texts = ["Alpha one", "Alpha two", "Beta one", "Beta two", "Gamma one"];
    let expected_media: [[f64; 4]; 5] = [
        [0.0, 0.0, 612.0, 792.0],
        [0.0, 0.0, 612.0, 792.0],
        [0.0, 0.0, 300.0, 200.0],
        [0.0, 0.0, 300.0, 200.0],
        [0.0, 0.0, 400.0, 400.0],
    ];
    // 注意：fitz 的 cropbox 用左上角原点（PDF 的 y 轴翻转），MediaBox 高 792，
    // 所以 PDF 坐标的 [10, 20, 600, 780] 在 fitz 里是 [10, 792-780, 600, 792-20]。
    let expected_crop: [[f64; 4]; 5] = [
        [10.0, 12.0, 600.0, 772.0],
        [10.0, 12.0, 600.0, 772.0],
        [0.0, 0.0, 300.0, 200.0],
        [0.0, 0.0, 300.0, 200.0],
        [0.0, 0.0, 400.0, 400.0],
    ];
    let expected_rot = [0, 0, 90, 90, 0];
    for (i, p) in pages_info.iter().enumerate() {
        assert_eq!(
            p["text"].as_str().unwrap(),
            expected_texts[i],
            "fitz 第 {} 页文字",
            i + 1
        );
        assert_eq!(
            p["rotation"].as_i64().unwrap(),
            expected_rot[i],
            "fitz 第 {} 页 Rotate",
            i + 1
        );
        assert_num_array(
            &p["mediabox"],
            &expected_media[i],
            &format!("fitz 第 {} 页 MediaBox", i + 1),
        );
        assert_num_array(
            &p["cropbox"],
            &expected_crop[i],
            &format!("fitz 第 {} 页 CropBox", i + 1),
        );
    }
}

// ---------------------------------------------------------------------------
// 2) 拆分：命名 / 分组 / 内容 / 页属性
// ---------------------------------------------------------------------------

#[test]
fn split_names_groups_and_contents() {
    init_pdfium();
    let dir = fresh_dir("split");
    let src = dir.join("发票合集_测试.pdf");
    let texts = ["Page 01", "Page 02", "Page 03", "Page 04", "Page 05"];
    make_inherited_pdf(&src, &texts, [0, 0, 595, 842], None, 0);

    // --- group_size = 2 → 3 组（2,2,1）---
    let out2 = dir.join("group2"); // 不存在，应自动创建
    let mut events: Vec<(usize, usize, String)> = Vec::new();
    let paths = {
        let mut cb = |i: usize, n: usize, name: &str| events.push((i, n, name.to_string()));
        split_pdf(&src, &out2, 2, &mut cb).expect("拆分应成功")
    };
    let names2 = [
        "发票合集_测试_第001-002页.pdf",
        "发票合集_测试_第003-004页.pdf",
        "发票合集_测试_第005页.pdf",
    ];
    assert_eq!(
        paths,
        names2.iter().map(|n| out2.join(n)).collect::<Vec<_>>()
    );
    assert_eq!(
        events,
        vec![
            (1, 3, names2[0].to_string()),
            (2, 3, names2[1].to_string()),
            (3, 3, names2[2].to_string()),
        ]
    );
    for p in &paths {
        assert!(p.exists(), "缺少拆分输出 {}", p.display());
    }
    let mut entries: Vec<String> = fs::read_dir(&out2)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    let mut want: Vec<String> = names2.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(entries, want, "输出目录不应有多余文件");

    let counts: Vec<usize> = paths
        .iter()
        .map(|p| Document::load(p).unwrap().get_pages().len())
        .collect();
    assert_eq!(counts, vec![2, 2, 1], "每组页数应为 2,2,1");

    // fitz 验证：内容、页序、继承的 MediaBox
    let mut fa: Vec<&str> = vec!["split"];
    fa.extend(paths.iter().map(|p| p.to_str().unwrap()));
    let info = fitz_check(&fa);
    let files = info["files"].as_array().unwrap();
    assert_eq!(files.len(), 3);
    assert_eq!(
        files[0]["texts"],
        serde_json::json!(["Page 01", "Page 02"])
    );
    assert_eq!(
        files[1]["texts"],
        serde_json::json!(["Page 03", "Page 04"])
    );
    assert_eq!(files[2]["texts"], serde_json::json!(["Page 05"]));
    for (gi, f) in files.iter().enumerate() {
        assert_eq!(
            f["pages"].as_u64().unwrap() as usize,
            f["texts"].as_array().unwrap().len(),
            "第 {} 组页数不符",
            gi + 1
        );
        for mb in f["mediaboxes"].as_array().unwrap() {
            assert_num_array(
                mb,
                &[0.0, 0.0, 595.0, 842.0],
                &format!("第 {} 组 MediaBox（应继承自 Pages 根）", gi + 1),
            );
        }
        for r in f["rotations"].as_array().unwrap() {
            assert_eq!(r.as_i64().unwrap(), 0);
        }
    }

    // 拆出来的文件用 pdfium 读文字：第一组只含 Page 01/02，不含 Page 03
    let first_txt = dir.join("first_group.txt");
    let cancel = AtomicBool::new(false);
    let chars = pdf_to_txt(&paths[0], &first_txt, &mut |_, _, _| {}, &cancel)
        .expect("拆分结果应可提取文字");
    let t = fs::read_to_string(&first_txt).unwrap();
    assert!(t.contains("Page 01") && t.contains("Page 02"));
    assert!(!t.contains("Page 03"), "第一组不应包含第三页文字");
    assert_eq!(chars, "Page 01".len() + "Page 02".len());

    // --- group_size = 1（以及 0 → 等同 1）→ 逐页，单页命名 ---
    let names1: Vec<String> = (1..=5)
        .map(|i| format!("发票合集_测试_第{i:03}页.pdf"))
        .collect();
    for (label, group) in [("group1", 1usize), ("group0", 0usize)] {
        let out = dir.join(label);
        let mut ev: Vec<(usize, usize, String)> = Vec::new();
        let ps = {
            let mut cb = |i: usize, n: usize, name: &str| ev.push((i, n, name.to_string()));
            split_pdf(&src, &out, group, &mut cb).unwrap_or_else(|e| panic!("{label} 拆分失败：{e}"))
        };
        assert_eq!(
            ps,
            names1.iter().map(|n| out.join(n)).collect::<Vec<_>>(),
            "{label} 输出文件名/顺序"
        );
        assert_eq!(ev.len(), 5, "{label} progress 次数");
        for (i, p) in ps.iter().enumerate() {
            assert_eq!(ev[i], (i + 1, 5, names1[i].clone()), "{label} progress 第 {} 次", i + 1);
            assert_eq!(
                Document::load(p).unwrap().get_pages().len(),
                1,
                "{label} 第 {} 个文件应只有 1 页",
                i + 1
            );
        }
    }

    // --- group_size = 3 → 001-003 / 004-005（最后一组不满）---
    let out3 = dir.join("group3");
    let paths3 = split_pdf(&src, &out3, 3, &mut |_, _, _| {}).expect("group_size=3 拆分应成功");
    assert_eq!(
        paths3,
        vec![
            out3.join("发票合集_测试_第001-003页.pdf"),
            out3.join("发票合集_测试_第004-005页.pdf"),
        ]
    );
    assert_eq!(Document::load(&paths3[0]).unwrap().get_pages().len(), 3);
    assert_eq!(Document::load(&paths3[1]).unwrap().get_pages().len(), 2);

    // --- group_size = 100 → 只有一组 001-005 ---
    let out100 = dir.join("group100");
    let paths100 = split_pdf(&src, &out100, 100, &mut |_, _, _| {}).expect("group_size=100 拆分应成功");
    assert_eq!(paths100, vec![out100.join("发票合集_测试_第001-005页.pdf")]);
    assert_eq!(Document::load(&paths100[0]).unwrap().get_pages().len(), 5);
}

// ---------------------------------------------------------------------------
// 3) 加密 / 解密：AES-256、错误密码文案、往返一致
// ---------------------------------------------------------------------------

#[test]
fn encrypt_decrypt_roundtrip_and_wrong_password_message() {
    init_pdfium();
    let dir = fresh_dir("crypt");
    let src = dir.join("secret.pdf");
    let texts = ["Secret one", "Secret two", "Secret three"];
    make_inherited_pdf(&src, &texts, [0, 0, 595, 842], None, 0);
    let pw = "P@ssw0rd-测试-2026";

    let enc = dir.join("secret_enc.pdf");
    encrypt_pdf(&src, &enc, pw).expect("加密应成功");
    assert!(enc.exists());
    let enc_bytes = fs::read(&enc).unwrap();
    assert!(enc_bytes.starts_with(b"%PDF-"), "加密输出应是 PDF");
    assert!(
        enc_bytes.windows(b"/Encrypt".len()).any(|w| w == b"/Encrypt"),
        "加密输出应含 /Encrypt"
    );
    assert!(
        !enc_bytes
            .windows(b"Secret one".len())
            .any(|w| w == b"Secret one"),
        "加密后不应能直接搜到明文文字"
    );

    // lopdf：无密码加载仍视为已加密；错误密码 → InvalidPassword；正确密码 → 解密成功
    let loaded = Document::load(&enc).expect("无密码也应能加载（对象仍为密文）");
    assert!(loaded.is_encrypted(), "无密码加载时应保持加密状态");
    match Document::load_with_password(&enc, "wrong-password") {
        Err(lopdf::Error::InvalidPassword) => {}
        other => panic!(
            "错误密码应返回 InvalidPassword，实际：{:?}",
            other.err().map(|e| e.to_string())
        ),
    }
    let mut ok = Document::load_with_password(&enc, pw).expect("正确密码应能加载");
    assert!(!ok.is_encrypted(), "正确认证后 is_encrypted 应为 false");
    assert_eq!(ok.get_pages().len(), 3);
    ok.encryption_state = None;

    // 业务接口：错误密码必须给出固定中文文案，且不写出输出文件
    let wrong_out = dir.join("should_not_exist.pdf");
    let err = decrypt_pdf(&enc, &wrong_out, "wrong-password").unwrap_err();
    assert_eq!(err, "密码错误，无法解密（请检查密码是否正确）");
    assert!(!wrong_out.exists(), "错误密码不应写出输出文件");

    // 正确密码 → 无密码输出
    let dec = dir.join("secret_dec.pdf");
    decrypt_pdf(&enc, &dec, pw).expect("正确密码解密应成功");
    let dec_doc = Document::load(&dec).expect("解密结果应可打开");
    assert!(!dec_doc.is_encrypted(), "解密输出不应带 /Encrypt");
    assert!(
        dec_doc.trailer.get(b"Encrypt").is_err(),
        "解密输出 trailer 不应含 Encrypt"
    );
    assert_eq!(dec_doc.get_pages().len(), 3);
    let dec_bytes = fs::read(&dec).unwrap();
    assert!(
        !dec_bytes.windows(b"/Encrypt".len()).any(|w| w == b"/Encrypt"),
        "解密输出字节中不应有 /Encrypt"
    );
    assert!(
        dec_bytes
            .windows(b"Secret one".len())
            .any(|w| w == b"Secret one"),
        "解密后应能直接搜到明文（内容流未压缩）"
    );

    // fitz 交叉验证：加密文档可认证、报告 AES-256、权限全开；解密文档可正常读
    let info = fitz_check(&["encrypt", enc.to_str().unwrap(), dec.to_str().unwrap(), pw]);
    assert!(info["enc_needs_pass"].as_bool().unwrap(), "fitz 应报告需要密码");
    assert!(
        info["enc_is_encrypted_before_auth"].as_bool().unwrap(),
        "fitz 认证前应报告 is_encrypted"
    );
    assert_eq!(
        info["wrong_auth"].as_i64().unwrap(),
        0,
        "fitz 用错误密码认证应失败"
    );
    assert!(
        info["right_auth"].as_i64().unwrap() > 0,
        "fitz 用正确密码认证应成功"
    );
    assert!(!info["enc_is_encrypted_after_auth"].as_bool().unwrap());
    assert_eq!(info["enc_pages"].as_u64().unwrap(), 3);
    assert_eq!(info["enc_texts"], serde_json::json!(texts));
    let enc_meta = info["enc_encryption"].as_str().unwrap_or("");
    assert!(
        enc_meta.contains("AES") && enc_meta.contains("256"),
        "fitz 报告的加密算法应为 AES-256，实际 {enc_meta:?}"
    );
    let perms = info["enc_permissions"].as_i64().unwrap();
    assert_eq!(
        (perms as u32) & 0xF3C,
        0xF3C,
        "权限应全开（8 个权限位全为 1），fitz permissions={perms}"
    );
    assert!(!info["dec_needs_pass"].as_bool().unwrap());
    assert!(!info["dec_is_encrypted"].as_bool().unwrap());
    assert_eq!(info["dec_pages"].as_u64().unwrap(), 3);
    assert_eq!(info["dec_texts"], serde_json::json!(texts));

    // 解密后的文件用 pdfium 读文字
    let txt_out = dir.join("dec.txt");
    let cancel = AtomicBool::new(false);
    let chars = pdf_to_txt(&dec, &txt_out, &mut |_, _, _| {}, &cancel)
        .expect("解密结果应能提取文字");
    let txt = fs::read_to_string(&txt_out).unwrap();
    assert!(txt.contains("Secret one") && txt.contains("Secret three"));
    assert_eq!(
        chars,
        "Secret one".chars().count() + "Secret two".chars().count() + "Secret three".chars().count()
    );

    // 未加密输入 → 允许“解密”另存（与原版一致）
    let plain_out = dir.join("plain_copy.pdf");
    decrypt_pdf(&src, &plain_out, "any-password").expect("未加密输入也应允许另存");
    let pd = Document::load(&plain_out).expect("另存结果应可打开");
    assert!(!pd.is_encrypted());
    assert_eq!(pd.get_pages().len(), 3);

    // 已加密文件不能直接合并 / 拆分 / 再次加密（无密码参数的入口）
    let mut cb = |_: usize, _: usize, _: &str| {};
    let e = merge_pdfs(&[enc.clone()], &dir.join("m.pdf"), &mut cb).unwrap_err();
    assert!(e.contains("已加密"), "加密文件合并应提示已加密：{e}");
    let e = split_pdf(&enc, &dir.join("s"), 1, &mut cb).unwrap_err();
    assert!(e.contains("已加密"), "加密文件拆分应提示已加密：{e}");
    let e = encrypt_pdf(&enc, &dir.join("e2.pdf"), "x").unwrap_err();
    assert!(e.contains("已加密"), "已加密文件再次加密应提示已加密：{e}");
}

// ---------------------------------------------------------------------------
// 4) PDF → TXT：格式、Unicode 字符数、空白页
// ---------------------------------------------------------------------------

#[test]
fn pdf_to_txt_format_chars_and_empty_pages() {
    init_pdfium();
    let dir = fresh_dir("txt");
    let src = dir.join("three.pdf");
    make_inherited_pdf(
        &src,
        &["Hello page one", "Hello page two", "Hello page three"],
        [0, 0, 595, 842],
        None,
        0,
    );
    let out = dir.join("out").join("three.txt");
    let cancel = AtomicBool::new(false);
    let mut events: Vec<(usize, usize, String)> = Vec::new();
    let chars = {
        let mut cb = |i: usize, n: usize, s: &str| events.push((i, n, s.to_string()));
        pdf_to_txt(&src, &out, &mut cb, &cancel).expect("TXT 提取应成功")
    };
    let txt = fs::read_to_string(&out).expect("TXT 应为 UTF-8");
    let expected = [
        "Hello page one",
        "----- 第 1 页 -----",
        "Hello page two",
        "----- 第 2 页 -----",
        "Hello page three",
        "----- 第 3 页 -----",
    ]
    .join("\n");
    assert_eq!(txt, expected);
    assert!(!txt.ends_with('\n'), "TXT 末尾不应有换行");
    assert_eq!(
        chars,
        "Hello page one".chars().count()
            + "Hello page two".chars().count()
            + "Hello page three".chars().count()
    );
    assert_eq!(
        events,
        vec![
            (1, 3, "第 1 页".to_string()),
            (2, 3, "第 2 页".to_string()),
            (3, 3, "第 3 页".to_string()),
        ]
    );

    // 空白页：不写正文但仍写分隔符；空文本不计数
    let src2 = dir.join("with_blank.pdf");
    make_inherited_pdf(&src2, &["Only one", "", "Only three"], [0, 0, 595, 842], None, 0);
    let out2 = dir.join("with_blank.txt");
    let mut ev2 = Vec::new();
    let chars2 = {
        let mut cb = |i: usize, n: usize, s: &str| ev2.push((i, n, s.to_string()));
        pdf_to_txt(&src2, &out2, &mut cb, &cancel).expect("含空白页的 TXT 提取应成功")
    };
    let txt2 = fs::read_to_string(&out2).unwrap();
    let expected2 = [
        "Only one",
        "----- 第 1 页 -----",
        "----- 第 2 页 -----",
        "Only three",
        "----- 第 3 页 -----",
    ]
    .join("\n");
    assert_eq!(txt2, expected2);
    assert_eq!(chars2, "Only one".len() + "Only three".len());
    assert_eq!(ev2.len(), 3, "空白页也要回调 progress");
    assert_eq!(ev2[1].0, 2);
    assert_eq!(ev2[1].2, "第 2 页");
}

// ---------------------------------------------------------------------------
// 5) PDF → TXT 取消
// ---------------------------------------------------------------------------

#[test]
fn pdf_to_txt_cancel_stops_and_writes_accumulated() {
    init_pdfium();
    let dir = fresh_dir("txt_cancel");
    let src = dir.join("five.pdf");
    make_inherited_pdf(
        &src,
        &[
            "Cancel page 1",
            "Cancel page 2",
            "Cancel page 3",
            "Cancel page 4",
            "Cancel page 5",
        ],
        [0, 0, 595, 842],
        None,
        0,
    );

    // 一开始就取消：不提取任何页，仍写出空文件，返回 0
    let out_pre = dir.join("pre.txt");
    let cancel_pre = AtomicBool::new(true);
    let mut events_pre: Vec<(usize, usize, String)> = Vec::new();
    let chars_pre = {
        let mut cb = |i: usize, n: usize, s: &str| events_pre.push((i, n, s.to_string()));
        pdf_to_txt(&src, &out_pre, &mut cb, &cancel_pre).expect("已取消也应正常返回")
    };
    assert_eq!(chars_pre, 0);
    assert!(events_pre.is_empty(), "已取消不应有任何 progress");
    assert_eq!(fs::read_to_string(&out_pre).unwrap(), "");

    // 第 2 页处理完后取消 → 只写前 2 页
    let out_mid = dir.join("mid.txt");
    let cancel_mid = AtomicBool::new(false);
    let mut events_mid: Vec<(usize, usize, String)> = Vec::new();
    let chars_mid = {
        let mut cb = |i: usize, n: usize, s: &str| {
            events_mid.push((i, n, s.to_string()));
            if i == 2 {
                cancel_mid.store(true, Ordering::Relaxed);
            }
        };
        pdf_to_txt(&src, &out_mid, &mut cb, &cancel_mid).expect("取消后应正常返回")
    };
    assert_eq!(events_mid.len(), 2, "取消后不应再处理第 3 页");
    assert_eq!(events_mid[0], (1, 5, "第 1 页".to_string()));
    assert_eq!(events_mid[1], (2, 5, "第 2 页".to_string()));
    let txt_mid = fs::read_to_string(&out_mid).unwrap();
    let expected_mid = [
        "Cancel page 1",
        "----- 第 1 页 -----",
        "Cancel page 2",
        "----- 第 2 页 -----",
    ]
    .join("\n");
    assert_eq!(txt_mid, expected_mid);
    assert_eq!(chars_mid, "Cancel page 1".len() * 2);
    assert!(!txt_mid.contains("Cancel page 3"));
}

// ---------------------------------------------------------------------------
// 6) 真实样例：发票合集 12 页 + text.pdf + scan.pdf
// ---------------------------------------------------------------------------

#[test]
fn real_invoice_samples_merge_split_and_txt() {
    init_pdfium();
    let invoice = fixture("multipage/发票合集_2026.pdf");
    let text = fixture("in/text.pdf");
    let scan = fixture("in/scan.pdf");
    if !(invoice.exists() && text.exists() && scan.exists()) {
        eprintln!("跳过：缺少 tests/fixtures 样例");
        return;
    }
    let dir = fresh_dir("samples");

    // --- 合并：发票合集(12) + text(1) + scan(1) = 14 页 ---
    let merged = dir.join("merged_14.pdf");
    let mut events: Vec<(usize, usize, String)> = Vec::new();
    let total = {
        let mut cb = |i: usize, n: usize, name: &str| events.push((i, n, name.to_string()));
        merge_pdfs(
            &[
                invoice.to_path_buf(),
                text.to_path_buf(),
                scan.to_path_buf(),
            ],
            &merged,
            &mut cb,
        )
        .expect("真实样例合并应成功")
    };
    assert_eq!(total, 14);
    assert_eq!(
        events,
        vec![
            (1, 3, "发票合集_2026.pdf".to_string()),
            (2, 3, "text.pdf".to_string()),
            (3, 3, "scan.pdf".to_string()),
        ]
    );
    let doc = Document::load(&merged).expect("真实样例合并结果应可被 lopdf 打开");
    assert_eq!(doc.get_pages().len(), 14);

    let info = fitz_check(&["merge", merged.to_str().unwrap()]);
    assert_eq!(info["pages"].as_u64().unwrap(), 14);
    assert!(!info["needs_pass"].as_bool().unwrap());
    let page_info = info["page_info"].as_array().unwrap();
    assert_eq!(page_info.len(), 14);
    for i in 0..12 {
        let t = page_info[i]["text"].as_str().unwrap();
        assert!(
            t.starts_with("电子发票（普通发票）"),
            "第 {} 页应以发票标题开头，实际：{:?}",
            i + 1,
            &t.chars().take(40).collect::<String>()
        );
        assert!(
            t.contains(&format!("2611200000{:02}", i + 1)),
            "第 {} 页应含对应发票号码，实际：{:?}",
            i + 1,
            &t.chars().take(80).collect::<String>()
        );
        assert_num_array(
            &page_info[i]["mediabox"],
            &[0.0, 0.0, 595.0, 842.0],
            &format!("fitz 合并后第 {} 页 MediaBox", i + 1),
        );
    }
    assert_eq!(
        page_info[12]["text"].as_str().unwrap(),
        "Invoice No. 2026-001  Amount 123.45\nItem\nPrice\nApple\n10.00",
        "text.pdf 应排在合并结果第 13 页"
    );
    assert_num_array(
        &page_info[12]["mediabox"],
        &[0.0, 0.0, 595.0, 842.0],
        "fitz 第 13 页 MediaBox",
    );
    assert_eq!(page_info[13]["text"].as_str().unwrap(), "");
    assert_num_array(
        &page_info[13]["mediabox"],
        &[0.0, 0.0, 500.0, 150.0],
        "fitz 第 14 页（scan）MediaBox",
    );

    // --- TXT：14 个分隔符、编号 1..=14、正文顺序与字符数 ---
    let txt_out = dir.join("merged_14.txt");
    let cancel = AtomicBool::new(false);
    let mut txt_events: Vec<(usize, usize, String)> = Vec::new();
    let chars = {
        let mut cb = |i: usize, n: usize, s: &str| txt_events.push((i, n, s.to_string()));
        pdf_to_txt(&merged, &txt_out, &mut cb, &cancel).expect("真实样例 TXT 提取应成功")
    };
    let txt = fs::read_to_string(&txt_out).unwrap();
    assert!(!txt.ends_with('\n'));
    let seps: Vec<&str> = txt
        .lines()
        .filter(|l| l.starts_with("----- 第 ") && l.ends_with(" 页 -----"))
        .collect();
    assert_eq!(seps.len(), 14, "应有 14 个页分隔符");
    for (i, s) in seps.iter().enumerate() {
        assert_eq!(*s, format!("----- 第 {} 页 -----", i + 1));
    }
    assert_eq!(txt_events.len(), 14);
    assert_eq!(txt_events[0], (1, 14, "第 1 页".to_string()));
    assert_eq!(txt_events[13], (14, 14, "第 14 页".to_string()));
    assert!(txt.contains("261120000001"));
    assert!(txt.contains("261120000012"));
    assert!(txt.contains("Invoice No. 2026-001"));
    assert!(!txt.contains("261120000013"));
    // 按分隔符切出各页正文：返回的字符数 == 各页正文（含页内换行）的 Unicode 字符总数
    let mut txt_pages: Vec<String> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    for line in txt.lines() {
        if line.starts_with("----- 第 ") && line.ends_with(" 页 -----") {
            txt_pages.push(cur.join("\n"));
            cur.clear();
        } else {
            cur.push(line);
        }
    }
    assert!(cur.is_empty(), "TXT 末尾应是第 14 页分隔符");
    assert_eq!(txt_pages.len(), 14, "按分隔符切出的页数");
    let text_chars: usize = txt_pages.iter().map(|p| p.chars().count()).sum();
    assert_eq!(
        chars, text_chars,
        "TXT 字符数应等于各页正文 Unicode 字符总数（含页内换行）"
    );
    // 与 fitz 交叉验证：换行/空格排布可能不同，但去掉所有空白后的正文应逐页一致
    let strip_ws = |s: &str| -> String { s.chars().filter(|c| !c.is_whitespace()).collect() };
    for i in 0..14 {
        assert_eq!(
            strip_ws(&txt_pages[i]),
            strip_ws(page_info[i]["text"].as_str().unwrap()),
            "第 {} 页 pdfium TXT 与 fitz 的正文（忽略空白）应一致",
            i + 1
        );
    }
    let fitz_chars: usize = page_info
        .iter()
        .map(|p| p["text"].as_str().unwrap().chars().count())
        .sum();
    eprintln!(
        "[samples] pdfium TXT chars={chars}, fitz stripped chars={fitz_chars}（换行/空格排布不同，字符数可有差异）"
    );

    // --- 拆分发票合集：group_size=3 → 4 组 ---
    let split_out = dir.join("invoice_split");
    let mut sev: Vec<(usize, usize, String)> = Vec::new();
    let parts = {
        let mut cb = |i: usize, n: usize, name: &str| sev.push((i, n, name.to_string()));
        split_pdf(&invoice, &split_out, 3, &mut cb).expect("发票合集拆分应成功")
    };
    let want_names = [
        "发票合集_2026_第001-003页.pdf",
        "发票合集_2026_第004-006页.pdf",
        "发票合集_2026_第007-009页.pdf",
        "发票合集_2026_第010-012页.pdf",
    ];
    assert_eq!(
        parts,
        want_names.iter().map(|n| split_out.join(n)).collect::<Vec<_>>()
    );
    assert_eq!(
        sev,
        want_names
            .iter()
            .enumerate()
            .map(|(i, n)| (i + 1, 4, n.to_string()))
            .collect::<Vec<_>>()
    );
    let mut fa: Vec<&str> = vec!["split"];
    fa.extend(parts.iter().map(|p| p.to_str().unwrap()));
    let sinfo = fitz_check(&fa);
    let sfiles = sinfo["files"].as_array().unwrap();
    assert_eq!(sfiles.len(), 4);
    for (gi, f) in sfiles.iter().enumerate() {
        assert_eq!(f["pages"].as_u64().unwrap(), 3, "第 {} 组应 3 页", gi + 1);
        let stexts = f["texts"].as_array().unwrap();
        assert_eq!(stexts.len(), 3);
        for (j, t) in stexts.iter().enumerate() {
            let pno = gi * 3 + j + 1;
            let ts = t.as_str().unwrap();
            assert!(
                ts.contains(&format!("2611200000{pno:02}")),
                "原第 {pno} 页应在第 {} 组第 {} 页，实际：{:?}",
                gi + 1,
                j + 1,
                &ts.chars().take(60).collect::<String>()
            );
        }
    }

    // --- 拆分发票合集：group_size=5 → 001-005 / 006-010 / 011-012（末组不满）---
    let split5_out = dir.join("invoice_split5");
    let p5 = split_pdf(&invoice, &split5_out, 5, &mut |_, _, _| {}).expect("group_size=5 拆分应成功");
    assert_eq!(
        p5.iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
        vec![
            "发票合集_2026_第001-005页.pdf".to_string(),
            "发票合集_2026_第006-010页.pdf".to_string(),
            "发票合集_2026_第011-012页.pdf".to_string(),
        ]
    );
    let p5_counts: Vec<usize> = p5
        .iter()
        .map(|p| Document::load(p).unwrap().get_pages().len())
        .collect();
    assert_eq!(p5_counts, vec![5, 5, 2]);

    // --- 拆分 text.pdf（单页）---
    let one_out = dir.join("text_split");
    let one = split_pdf(&text, &one_out, 1, &mut |_, _, _| {}).expect("text.pdf 拆分应成功");
    assert_eq!(one, vec![one_out.join("text_第001页.pdf")]);
    assert_eq!(Document::load(&one[0]).unwrap().get_pages().len(), 1);
}

// ---------------------------------------------------------------------------
// 7) 错误路径：中文文案、不 panic、不产生半成品
// ---------------------------------------------------------------------------

#[test]
fn error_messages_are_chinese_and_dont_panic() {
    init_pdfium();
    let dir = fresh_dir("errors");
    let missing = dir.join("nope.pdf");
    let out = dir.join("out.pdf");
    let mut cb = |_: usize, _: usize, _: &str| {};

    let e = merge_pdfs(&[], &out, &mut cb).unwrap_err();
    assert!(e.contains("没有"), "空列表合并应给出中文提示：{e}");

    let e = merge_pdfs(&[missing.clone()], &out, &mut cb).unwrap_err();
    assert!(
        e.contains("无法打开") && e.contains("nope.pdf"),
        "缺文件合并错误应含文件名：{e}"
    );
    assert!(!out.exists(), "失败时不应产生输出");

    let e = split_pdf(&missing, &dir.join("splitout"), 2, &mut cb).unwrap_err();
    assert!(e.contains("无法打开") && e.contains("nope.pdf"), "缺文件拆分错误：{e}");

    let e = encrypt_pdf(&missing, &out, "pw").unwrap_err();
    assert!(e.contains("无法打开"), "缺文件加密错误：{e}");

    let e = decrypt_pdf(&missing, &out, "pw").unwrap_err();
    assert!(e.contains("无法打开"), "缺文件解密错误：{e}");

    let bad = dir.join("bad.pdf");
    fs::write(&bad, b"this is definitely not a pdf").unwrap();
    let e = merge_pdfs(&[bad.clone()], &out, &mut cb).unwrap_err();
    assert!(
        e.contains("bad.pdf") && e.contains("无法打开"),
        "损坏 PDF 合并错误应含文件名：{e}"
    );
    let e = decrypt_pdf(&bad, &out, "pw").unwrap_err();
    assert!(e.contains("无法打开"), "损坏 PDF 解密错误：{e}");
    assert_ne!(
        e, "密码错误，无法解密（请检查密码是否正确）",
        "损坏文件不应误报为密码错误"
    );

    let cancel = AtomicBool::new(false);
    let e = pdf_to_txt(&missing, &out, &mut cb, &cancel).unwrap_err();
    assert!(
        e.contains("无法打开") && e.contains("nope.pdf"),
        "缺文件 TXT 错误：{e}"
    );
    let e = pdf_to_txt(&bad, &out, &mut cb, &cancel).unwrap_err();
    assert!(e.contains("无法打开"), "损坏 PDF TXT 错误：{e}");
}
