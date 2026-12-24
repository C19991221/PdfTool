//! 图片处理：批量格式转换 + 图片合并为 PDF。
//!
//! 语义对齐原版 Python `core/image_engine.py`：
//! - 动图（GIF / WebP）取第一帧；
//! - EXIF 方向转正；
//! - JPG / BMP 无透明通道：带 alpha 的图先铺白底再转 RGB；
//! - PNG / TIFF 保留透明；WEBP 保留透明，但 image 0.25 只有无损编码入口（原版 quality=92 有损）；
//! - 图片 → PDF：每张图一页，页宽 = 像素宽 * 72 / 96，超过 595pt 时等比缩到 595pt。

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use image::codecs::gif::GifEncoder;
use image::codecs::webp::WebPEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, ExtendedColorType, ImageDecoder, ImageFormat, ImageReader};
use lopdf::{dictionary, Document, Object, Stream};

/// 支持的输入图片扩展名（小写、带点）。
pub const IMAGE_EXTS: &[&str] = &[".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tiff", ".tif", ".gif"];
/// 可选输出格式（小写，不带点）。
pub const OUT_FORMATS: &[&str] = &["png", "jpg", "webp", "bmp", "tiff", "gif"];

fn basename(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// 递归扫描目录下所有图片，按文件名自然排序（对齐原版 `find_images`）。
pub fn find_images(dir: &Path) -> Vec<PathBuf> {
    crate::util::find_files(dir, IMAGE_EXTS)
}

/// 解码一张图片并应用 EXIF 方向；动图只取第一帧。
fn decode_oriented(src: &Path) -> Result<DynamicImage, String> {
    let reader = ImageReader::open(src)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    // 非 JPEG 等格式默认返回 NoTransforms；读方向失败时也不阻断解码。
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// 把可能带 alpha 的图片铺到白底上并转成 RGB8（JPG / BMP 用，对齐 PIL `bg.paste(rgba, mask=alpha)`）。
fn flatten_on_white(img: &DynamicImage) -> image::RgbImage {
    if img.color().has_alpha() {
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        let mut out = image::RgbImage::new(w, h);
        for (dst, src) in out.pixels_mut().zip(rgba.pixels()) {
            let a = src[3] as u32;
            let inv = 255 - a;
            for c in 0..3 {
                dst[c] = ((src[c] as u32 * a + 255 * inv + 127) / 255) as u8;
            }
        }
        out
    } else {
        img.to_rgb8()
    }
}

/// 单张格式转换。`target` 已保证是 OUT_FORMATS 中的小写项。
fn convert_one(src: &Path, out: &Path, target: &str) -> Result<(), String> {
    let img = decode_oriented(src)?;
    match target {
        "jpg" => {
            // PIL JPEG 默认 quality=75，与 image 的 JpegEncoder::new 默认值一致。
            let rgb = flatten_on_white(&img);
            rgb.save_with_format(out, ImageFormat::Jpeg)
                .map_err(|e| e.to_string())
        }
        "bmp" => {
            let rgb = flatten_on_white(&img);
            rgb.save_with_format(out, ImageFormat::Bmp)
                .map_err(|e| e.to_string())
        }
        "png" => {
            // PNG 编码器原生支持 L8/La8/Rgb8/Rgba8/L16/La16/Rgb16/Rgba16，透明直接保留。
            img.save_with_format(out, ImageFormat::Png)
                .map_err(|e| e.to_string())
        }
        "tiff" => {
            // image 的 TIFF 编码器不支持 La8/La16，这里统一成 RGB8 / RGBA8。
            let normalized: DynamicImage = if img.color().has_alpha() {
                DynamicImage::ImageRgba8(img.to_rgba8())
            } else {
                DynamicImage::ImageRgb8(img.to_rgb8())
            };
            normalized
                .save_with_format(out, ImageFormat::Tiff)
                .map_err(|e| e.to_string())
        }
        "gif" => {
            // GIF 编码器接受 Rgba8 / Rgb8（内部转调色板）；统一用 Rgba8 以保留透明。
            let rgba = img.to_rgba8();
            let file = File::create(out).map_err(|e| e.to_string())?;
            let mut encoder = GifEncoder::new(BufWriter::new(file));
            encoder
                .encode(
                    rgba.as_raw(),
                    rgba.width(),
                    rgba.height(),
                    ExtendedColorType::Rgba8,
                )
                .map_err(|e| e.to_string())
        }
        "webp" => {
            // image 0.25 的 WebP 编码器只有无损入口（VP8L）；原版为 quality=92 有损。
            let file = File::create(out).map_err(|e| e.to_string())?;
            let mut writer = BufWriter::new(file);
            if img.color().has_alpha() {
                let rgba = img.to_rgba8();
                WebPEncoder::new_lossless(&mut writer)
                    .encode(
                        rgba.as_raw(),
                        rgba.width(),
                        rgba.height(),
                        ExtendedColorType::Rgba8,
                    )
                    .map_err(|e| e.to_string())
            } else {
                let rgb = img.to_rgb8();
                WebPEncoder::new_lossless(&mut writer)
                    .encode(
                        rgb.as_raw(),
                        rgb.width(),
                        rgb.height(),
                        ExtendedColorType::Rgb8,
                    )
                    .map_err(|e| e.to_string())
            }
        }
        other => Err(format!("不支持的目标格式：{other}")),
    }
}

/// 批量图片格式转换。
///
/// 输出 `{src_stem}.{target.lower()}` 到 `out_dir`；每个文件（无论成败）调用一次
/// `progress(idx_1based, total, 源 basename)`。返回 `(成功数, 错误列表)`，
/// 错误字符串格式 `{basename}：{err}`（全角冒号）。
/// `target` 不合法 → `(0, vec![format!("不支持的目标格式：{target}")])`。
pub fn convert_images(
    images: &[PathBuf],
    out_dir: &Path,
    target: &str,
    progress: &mut dyn FnMut(usize, usize, &str),
    cancel: &AtomicBool,
) -> (usize, Vec<String>) {
    let fmt = target.to_lowercase();
    if !OUT_FORMATS.contains(&fmt.as_str()) {
        return (0, vec![format!("不支持的目标格式：{target}")]);
    }
    let _ = std::fs::create_dir_all(out_dir);

    let total = images.len();
    let mut ok = 0usize;
    let mut errors: Vec<String> = Vec::new();
    for (i, src) in images.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let name = basename(src);
        let stem = src
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let out = out_dir.join(format!("{stem}.{fmt}"));
        match convert_one(src, &out, &fmt) {
            Ok(()) => ok += 1,
            Err(e) => errors.push(format!("{name}：{e}")),
        }
        progress(i + 1, total, &name);
    }
    (ok, errors)
}

/// 每图一页生成 PDF。
///
/// 页尺寸：`w_pt = w_px * 72 / 96`，`h_pt = h_px * 72 / 96`；若 `w_pt > 595` 则等比缩到宽 595。
/// 每图先做 EXIF 方向校正；`progress(idx_1based, total, 源 basename)` 每页一次；
/// `cancel` 每张前检查。0 页 → `Err("没有生成任何页面（可能已取消）")`。返回页数。
pub fn images_to_pdf(
    images: &[PathBuf],
    out_path: &Path,
    progress: &mut dyn FnMut(usize, usize, &str),
    cancel: &AtomicBool,
) -> Result<usize, String> {
    let total = images.len();
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut page_ids: Vec<Object> = Vec::new();
    let mut page_count = 0usize;

    for (i, src) in images.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let name = basename(src);
        let img = decode_oriented(src).map_err(|e| format!("{name}：{e}"))?;
        // PDF 页面底色为白：统一铺白转 RGB8，透明区域显示为白色。
        let rgb = flatten_on_white(&img);
        let (w_px, h_px) = (rgb.width() as f64, rgb.height() as f64);
        let mut w_pt = w_px * 72.0 / 96.0;
        let mut h_pt = h_px * 72.0 / 96.0;
        if w_pt > 595.0 {
            let scale = 595.0 / w_pt;
            w_pt = 595.0;
            h_pt *= scale;
        }

        let img_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => rgb.width() as i64,
                "Height" => rgb.height() as i64,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
            },
            rgb.into_raw(),
        ));

        // 内容流：把 1x1 的图片空间铺满整页（q / cm / Do / Q）。
        let content = format!(
            "q\n{:.4} 0 0 {:.4} 0 0 cm\n/Im0 Do\nQ\n",
            w_pt, h_pt
        );
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));

        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), w_pt.into(), h_pt.into()],
            "Resources" => dictionary! {
                "XObject" => dictionary! { "Im0" => img_id },
            },
            "Contents" => content_id,
        });
        page_ids.push(page_id.into());
        page_count += 1;

        progress(i + 1, total, &name);
    }

    if page_count == 0 {
        return Err("没有生成任何页面（可能已取消）".to_string());
    }

    let pages = dictionary! {
        "Type" => "Pages",
        "Kids" => page_ids,
        "Count" => page_count as i64,
    };
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.compress();

    if let Some(parent) = out_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    doc.save(out_path).map_err(|e| e.to_string())?;
    Ok(page_count)
}
