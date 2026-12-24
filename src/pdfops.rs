//! PDF 页面级操作：合并、拆分、加密、解密、TXT 文字提取。
//!
//! 语义对齐原版 Python `core/pdf_engine.py`，接口见 `docs/module-contracts.md` 第 1 节：
//! - 合并 / 拆分 / 加解密使用 lopdf；
//! - TXT 文字提取使用 pdfium（`crate::pdfium_util::load_pdfium`）。
//!
//! 所有错误信息均为面向用户的中文；不 panic。

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
use lopdf::{Dictionary, Document, EncryptionState, EncryptionVersion, Object, ObjectId, Permissions};
use rand::Rng;

// ---------------------------------------------------------------------------
// 公共小工具
// ---------------------------------------------------------------------------

/// 取路径的最后一段（文件名）用于进度回调与报错文案。
fn basename(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// 确保输出文件的父目录存在。
fn ensure_parent_dir(out: &Path) -> Result<(), String> {
    match out.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建输出目录「{}」：{e}", parent.display())),
        _ => Ok(()),
    }
}

/// 把文档写到 `out`（自动创建父目录）。
fn save_document(doc: &mut Document, out: &Path) -> Result<(), String> {
    ensure_parent_dir(out)?;
    doc.save(out)
        .map_err(|e| format!("无法写入「{}」：{e}", out.display()))?;
    Ok(())
}

fn load_plain(path: &Path, name: &str) -> Result<Document, String> {
    Document::load(path).map_err(|e| format!("无法打开 PDF「{name}」：{e}"))
}

/// 带密码保护的 PDF 不能直接合并 / 拆分 / 再次加密（没有密码参数）。
fn ensure_not_encrypted(doc: &Document, name: &str, action: &str) -> Result<(), String> {
    if doc.is_encrypted() {
        return Err(format!(
            "「{name}」已加密，无法{action}（请先解密后再试）"
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 合并
// ---------------------------------------------------------------------------

/// 沿 /Parent 链查找页面继承属性（MediaBox / CropBox / Resources / Rotate 等）。
///
/// 返回值保持原对象（可能是间接引用）；`Null` 或悬空引用视作“未设置”，继续向上找。
/// 逻辑参照 lopdf 自带 examples/merge.rs 的 `inherited_page_attribute`。
fn inherited_page_attribute(
    doc: &Document,
    page_id: ObjectId,
    key: &[u8],
) -> Result<Option<Object>, lopdf::Error> {
    let mut current = page_id;
    let mut visited: HashSet<ObjectId> = HashSet::new();
    loop {
        if !visited.insert(current) {
            return Err(lopdf::Error::ReferenceCycle(current));
        }
        let node = doc.get_dictionary(current)?;
        if let Ok(value) = node.get(key) {
            match doc.dereference(value) {
                Ok((_, Object::Null)) => {}
                Ok(_) => return Ok(Some(value.clone())),
                Err(lopdf::Error::ObjectNotFound(_)) => {}
                Err(e) => return Err(e),
            }
        }
        match node.get(b"Parent") {
            Err(_) | Ok(Object::Null) => return Ok(None),
            Ok(parent) => current = parent.as_reference()?,
        }
    }
}

/// 把页面继承来的 MediaBox / CropBox / Resources / Rotate 落到页面字典本身。
///
/// 必须在 renumber 之前调用：继承值里的间接引用依赖原文档的对象号。
fn materialize_page_attributes(doc: &mut Document, page_id: ObjectId) -> Result<(), lopdf::Error> {
    let media_box = inherited_page_attribute(doc, page_id, b"MediaBox")?
        .ok_or_else(|| lopdf::Error::DictKey("MediaBox".to_string()))?;
    let crop_box = inherited_page_attribute(doc, page_id, b"CropBox")?
        .unwrap_or_else(|| media_box.clone());
    let resources = inherited_page_attribute(doc, page_id, b"Resources")?
        .unwrap_or_else(|| Object::Dictionary(Dictionary::new()));
    let rotation = inherited_page_attribute(doc, page_id, b"Rotate")?
        .unwrap_or(Object::Integer(0));
    let page = doc.get_dictionary_mut(page_id)?;
    page.set("MediaBox", media_box);
    page.set("CropBox", crop_box);
    page.set("Resources", resources);
    page.set("Rotate", rotation);
    Ok(())
}

/// 按给定顺序合并多个 PDF → `out`。返回总页数。
///
/// `progress(idx_1based, total_files, 源文件 basename)` 在每个源文件合并后调用一次。
/// 页面继承属性（MediaBox / CropBox / Resources / Rotate）会先具体化到页面字典，
/// 然后重建 Pages 树与 Catalog；旧页树、旧 Catalog 等不可达对象会被清理。
pub fn merge_pdfs(
    paths: &[PathBuf],
    out: &Path,
    progress: &mut dyn FnMut(usize, usize, &str),
) -> Result<usize, String> {
    if paths.is_empty() {
        return Err("没有可合并的 PDF 文件".to_string());
    }
    let total_files = paths.len();
    let mut merged = Document::with_version("1.5");
    let mut next_id: u32 = 1;
    let mut page_ids: Vec<ObjectId> = Vec::new();
    let mut info: Option<Object> = None;

    for (idx, path) in paths.iter().enumerate() {
        let name = basename(path);
        let mut doc = load_plain(path, &name)?;
        ensure_not_encrypted(&doc, &name, "合并")?;

        let pages = doc.get_pages();
        let page_numbers: Vec<u32> = pages.keys().copied().collect();

        // 1) 先把继承属性落到页面字典（此时对象号还是原文档的）。
        for pno in &page_numbers {
            let page_id = pages[pno];
            materialize_page_attributes(&mut doc, page_id).map_err(|e| {
                format!("无法读取「{name}」第 {pno} 页的页面属性：{e}")
            })?;
        }

        if pages.is_empty() {
            progress(idx + 1, total_files, &name);
            continue;
        }

        // 2) 重新编号到合并文档的号段，避免对象号冲突。
        doc.renumber_objects_with(next_id);
        if info.is_none() {
            info = doc.trailer.get(b"Info").ok().cloned();
        }
        next_id = doc.max_id + 1;

        // 3) 重新编号后按页序取页面对象号，并把对象并入合并文档。
        let renumbered_pages = doc.get_pages();
        page_ids.extend(renumbered_pages.values().copied());
        merged.max_id = doc.max_id;
        merged.objects.extend(doc.objects);

        progress(idx + 1, total_files, &name);
    }

    let total_pages = page_ids.len();
    if total_pages == 0 {
        return Err("没有可合并的页面（源 PDF 均为空）".to_string());
    }

    // 4) 新建 Pages 根节点 + Catalog，并把每个页面的 /Parent 指向新根。
    let pages_id = merged
        .try_new_object_id()
        .map_err(|e| format!("合并失败：{e}"))?;
    let catalog_id = merged
        .try_new_object_id()
        .map_err(|e| format!("合并失败：{e}"))?;

    for id in &page_ids {
        match merged.objects.get_mut(id) {
            Some(Object::Dictionary(dict)) => dict.set("Parent", Object::Reference(pages_id)),
            _ => return Err("合并失败：页面对象缺失或类型异常".to_string()),
        }
    }

    let kids: Vec<Object> = page_ids.iter().map(|id| Object::Reference(*id)).collect();
    let mut pages_dict = Dictionary::new();
    pages_dict.set("Type", Object::Name(b"Pages".to_vec()));
    pages_dict.set("Kids", Object::Array(kids));
    pages_dict.set("Count", Object::Integer(total_pages as i64));
    merged
        .objects
        .insert(pages_id, Object::Dictionary(pages_dict));

    let mut catalog = Dictionary::new();
    catalog.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog.set("Pages", Object::Reference(pages_id));
    merged
        .objects
        .insert(catalog_id, Object::Dictionary(catalog));

    merged.trailer.set("Root", Object::Reference(catalog_id));
    merged.trailer.remove(b"Encrypt");
    if let Some(info) = info {
        merged.trailer.set("Info", info);
    }

    // 5) 清理旧 Catalog / 旧 Pages 树等不可达对象，压紧编号并压缩流。
    merged.prune_objects();
    merged.renumber_objects();
    merged.compress();

    save_document(&mut merged, out)?;
    Ok(total_pages)
}

// ---------------------------------------------------------------------------
// 拆分
// ---------------------------------------------------------------------------

/// 拆分一个 PDF。`group_size <= 1` → 逐页；`> 1` → 每 `group_size` 页一组（最后一组可不满）。
///
/// 输出命名：单页 `{stem}_第{start+1:03}页.pdf`；多页 `{stem}_第{start+1:03}-{end:03}页.pdf`
/// （`end` 为 1-based 末页号，如 001-003）。
/// `progress(done_parts_1based, total_parts, 输出文件 basename)`，每个输出文件写完调用一次。
pub fn split_pdf(
    path: &Path,
    out_dir: &Path,
    group_size: usize,
    progress: &mut dyn FnMut(usize, usize, &str),
) -> Result<Vec<PathBuf>, String> {
    let name = basename(path);
    let doc = load_plain(path, &name)?;
    ensure_not_encrypted(&doc, &name, "拆分")?;

    let total = doc.get_pages().len();
    if total == 0 {
        return Err(format!("「{name}」没有可拆分的页面"));
    }

    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "文档".to_string());
    let step = if group_size <= 1 { 1 } else { group_size };
    let ranges: Vec<(usize, usize)> = (0..total)
        .step_by(step)
        .map(|start| (start, (start + step).min(total)))
        .collect();
    let total_parts = ranges.len();

    fs::create_dir_all(out_dir)
        .map_err(|e| format!("无法创建输出目录「{}」：{e}", out_dir.display()))?;

    let mut out_paths: Vec<PathBuf> = Vec::with_capacity(total_parts);
    for (i, &(start, end)) in ranges.iter().enumerate() {
        let file_name = if end - start == 1 {
            format!("{stem}_第{:03}页.pdf", start + 1)
        } else {
            format!("{stem}_第{:03}-{:03}页.pdf", start + 1, end)
        };
        let out_path = out_dir.join(&file_name);

        let mut sub = doc.clone();
        // delete_pages 接受 1-based 页号：删掉不在 [start+1, end] 区间内的页。
        let remove: Vec<u32> = (1..=total as u32)
            .filter(|p| {
                let p = *p as usize;
                p <= start || p > end
            })
            .collect();
        sub.delete_pages(&remove);
        sub.prune_objects();
        sub.compress();
        save_document(&mut sub, &out_path)?;

        out_paths.push(out_path);
        progress(i + 1, total_parts, &file_name);
    }

    Ok(out_paths)
}

// ---------------------------------------------------------------------------
// 加密 / 解密
// ---------------------------------------------------------------------------

/// AES-256 加密（user_pw = owner_pw = password），写 `out`。
///
/// 使用 lopdf 的 V5 / R6（AES-256）安全处理器，权限全开（与原版 fitz 默认一致）。
pub fn encrypt_pdf(path: &Path, out: &Path, password: &str) -> Result<(), String> {
    let name = basename(path);
    let mut doc = load_plain(path, &name)?;
    ensure_not_encrypted(&doc, &name, "加密")?;

    let mut key = [0u8; 32];
    rand::rng().fill_bytes(&mut key);

    let mut crypt_filters: BTreeMap<Vec<u8>, Arc<dyn CryptFilter>> = BTreeMap::new();
    crypt_filters.insert(b"StdCF".to_vec(), Arc::new(Aes256CryptFilter));

    let version = EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters,
        file_encryption_key: &key,
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: password,
        user_password: password,
        permissions: Permissions::all(),
    };
    let state = EncryptionState::try_from(version).map_err(|e| format!("加密失败：{e}"))?;
    doc.encrypt(&state).map_err(|e| format!("加密失败：{e}"))?;

    save_document(&mut doc, out)?;
    Ok(())
}

/// 解密写 `out`（去掉密码保护）。密码错误返回固定中文文案。
///
/// 输入本来就未加密时：正常另存为无密码 `out`（原版允许）。
pub fn decrypt_pdf(path: &Path, out: &Path, password: &str) -> Result<(), String> {
    let name = basename(path);
    let mut doc = Document::load_with_password(path, password).map_err(|e| match e {
        lopdf::Error::InvalidPassword => "密码错误，无法解密（请检查密码是否正确）".to_string(),
        other => format!("无法打开 PDF「{name}」：{other}"),
    })?;

    if doc.is_encrypted() {
        // 理论上不会走到这里（成功认证后 trailer 的 /Encrypt 已被移除）；保守处理。
        return Err("密码错误，无法解密（请检查密码是否正确）".to_string());
    }
    // 清掉解密状态，保存为普通无密码 PDF。
    doc.encryption_state = None;
    save_document(&mut doc, out)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// PDF → TXT
// ---------------------------------------------------------------------------

/// PDF → TXT。每页：`text = 页文字.trim()`；非空则先 push text 并累加 chars（Unicode 字符数）；
/// 然后每页都 push `"----- 第 {pno} 页 -----"`；最后 `lines.join("\n")` 以 UTF-8 写入 `out`
/// （无末尾换行）。返回总字符数；`cancel` 在每页开始时检查（取消则停止并写出已累积内容）。
/// `progress(pno_1based, total_pages, format!("第 {pno} 页"))` 每页一次。
pub fn pdf_to_txt(
    path: &Path,
    out: &Path,
    progress: &mut dyn FnMut(usize, usize, &str),
    cancel: &AtomicBool,
) -> Result<usize, String> {
    let name = basename(path);
    let pdfium = crate::pdfium_util::load_pdfium()?;
    let doc = pdfium
        .load_pdf_from_file(path, None::<&str>)
        .map_err(|e| format!("无法打开 PDF「{name}」：{e}"))?;

    let pages = doc.pages();
    let total_pages = pages.len().max(0) as usize;

    let mut lines: Vec<String> = Vec::new();
    let mut total_chars: usize = 0;

    for pno in 1..=total_pages {
        if cancel.load(Ordering::Relaxed) {
            break;
        }

        let page = pages
            .get((pno - 1) as i32)
            .map_err(|e| format!("无法读取「{name}」第 {pno} 页：{e}"))?;
        let raw = page
            .text()
            .map_err(|e| format!("无法提取「{name}」第 {pno} 页文字：{e}"))?
            .all();

        // pdfium 用 \r\n 分行；统一成 \n 再 trim，保证字符数与输出稳定。
        let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
        let text = normalized.trim();
        if !text.is_empty() {
            lines.push(text.to_string());
            total_chars += text.chars().count();
        }
        lines.push(format!("----- 第 {pno} 页 -----"));
        progress(pno, total_pages, &format!("第 {pno} 页"));
    }

    ensure_parent_dir(out)?;
    fs::write(out, lines.join("\n"))
        .map_err(|e| format!("无法写入「{}」：{e}", out.display()))?;
    Ok(total_chars)
}
