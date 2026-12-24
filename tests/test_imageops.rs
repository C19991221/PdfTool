//! imageops 模块集成测试：图片格式转换 + 图片合并 PDF。
//!
//! 素材由 Python + Pillow 生成，PDF 渲染校验用 PyMuPDF（fitz）。
//! 运行前设置 PDFTOOL_PYTHON 指向装有 requirements.txt（及 PyMuPDF）的 Python；
//! 测试产物默认写到系统临时目录的 pdftool-rs-tests 下，可用 PDFTOOL_TEST_TMP 覆盖。
//! 运行：cargo test --release --test test_imageops

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use image::{DynamicImage, GenericImageView, ImageFormat};
use pdftool::imageops::{convert_images, find_images, images_to_pdf, IMAGE_EXTS, OUT_FORMATS};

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

fn tmp_root() -> PathBuf {
    std::env::var_os("PDFTOOL_TEST_TMP")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("pdftool-rs-tests"))
        .join("imageops")
}

/// 调用 venv Python 执行脚本；失败时把 stdout/stderr 一并打印出来。
fn run_python(script: &Path, args: &[&str]) -> String {
    let python = python_exe();
    let mut cmd = Command::new(&python);
    cmd.arg("-X").arg("utf8").arg(script);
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
        "Python 脚本 {} 失败（exit={:?}）\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}",
        script.display(),
        out.status.code()
    );
    stdout
}

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).unwrap_or_else(|e| panic!("写脚本 {} 失败：{e}", path.display()));
    path
}

/// 生成（一次）并返回素材目录。
fn assets() -> &'static PathBuf {
    static ASSETS: OnceLock<PathBuf> = OnceLock::new();
    ASSETS.get_or_init(|| {
        let root = tmp_root();
        fs::create_dir_all(&root).expect("创建测试根目录");
        let script = write_script(&root, "gen_assets.py", GEN_ASSETS_PY);
        let out = root.join("assets");
        let stdout = run_python(&script, &[out.to_str().expect("非 UTF-8 路径")]);
        assert!(stdout.contains("generated"), "素材生成输出异常：{stdout}");
        for rel in [
            "rgba.png",
            "transparent.gif",
            "anim.gif",
            "plain.jpg",
            "plain.bmp",
            "rgba.tiff",
            "rgba.webp",
            "anim.webp",
            "exif6.jpg",
            "exif3.jpg",
            "pdf/01_red.png",
        ] {
            assert!(out.join(rel).is_file(), "缺少素材 {rel}");
        }
        out
    })
}

/// 每个测试独立的输出目录（先清空）。
fn fresh_dir(name: &str) -> PathBuf {
    let dir = tmp_root().join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("创建 {} 失败：{e}", dir.display()));
    dir
}

fn decode(path: &Path) -> DynamicImage {
    image::ImageReader::open(path)
        .unwrap_or_else(|e| panic!("打开输出 {} 失败：{e}", path.display()))
        .with_guessed_format()
        .unwrap_or_else(|e| panic!("猜测输出格式 {} 失败：{e}", path.display()))
        .decode()
        .unwrap_or_else(|e| panic!("解码输出 {} 失败：{e}", path.display()))
}

fn px(img: &DynamicImage, x: u32, y: u32) -> [u8; 4] {
    let rgba = img.to_rgba8();
    let p = rgba.get_pixel(x, y);
    [p[0], p[1], p[2], p[3]]
}

/// 断言 RGB 三分量在容差内（忽略 alpha）。
fn assert_rgb(actual: [u8; 4], expected: [u8; 3], tol: i32, ctx: &str) {
    for c in 0..3 {
        let diff = (actual[c] as i32 - expected[c] as i32).abs();
        assert!(
            diff <= tol,
            "{ctx}：实际 {:?} 期望 {:?}（通道 {c} 差 {diff}，容差 {tol}）",
            &actual[..3],
            expected
        );
    }
}

fn assert_rgb_json(v: &serde_json::Value, expected: [u8; 3], tol: i32, ctx: &str) {
    let arr = v
        .as_array()
        .unwrap_or_else(|| panic!("{ctx}：不是 RGB 数组：{v}"));
    assert!(arr.len() >= 3, "{ctx}：RGB 数组长度不足：{v}");
    let got = [
        arr[0].as_u64().unwrap() as i32,
        arr[1].as_u64().unwrap() as i32,
        arr[2].as_u64().unwrap() as i32,
    ];
    for c in 0..3 {
        let diff = (got[c] - expected[c] as i32).abs();
        assert!(
            diff <= tol,
            "{ctx}：实际 {got:?} 期望 {expected:?}（通道 {c} 差 {diff}，容差 {tol}）"
        );
    }
}

/// 用 PIL 打开一批输出，返回 format / mode / size / frames。
fn pil_info(dir: &Path, paths: &[&Path]) -> Vec<serde_json::Value> {
    let script = write_script(dir, "verify_pil.py", VERIFY_PIL_PY);
    let args: Vec<&str> = paths
        .iter()
        .map(|p| p.to_str().expect("非 UTF-8 路径"))
        .collect();
    let out = run_python(&script, &args);
    let value: serde_json::Value =
        serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("PIL 校验输出不是 JSON：{e}\n{out}"));
    value.as_array().cloned().expect("PIL 校验输出应为数组")
}

/// 用 PyMuPDF 打开 PDF，返回页数、每页 MediaBox、图像数、2x 渲染像素样本。
fn verify_pdf(dir: &Path, pdf: &Path) -> serde_json::Value {
    let script = write_script(dir, "verify_pdf.py", VERIFY_PDF_PY);
    let out = run_python(&script, &[pdf.to_str().expect("非 UTF-8 路径")]);
    serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("fitz 校验输出不是 JSON：{e}\n{out}"))
}

#[test]
fn constants_match_contract() {
    assert_eq!(
        IMAGE_EXTS,
        &[".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tiff", ".tif", ".gif"][..]
    );
    assert_eq!(OUT_FORMATS, &["png", "jpg", "webp", "bmp", "tiff", "gif"][..]);
}

#[test]
fn find_images_is_recursive_and_naturally_sorted() {
    let scan = assets().join("scan");
    let found = find_images(&scan);
    let names: Vec<String> = found
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        vec![
            "1.png",
            "2.png",
            "10.png",
            "img1.png",
            "img2.png",
            "img10.png",
            "upper.GIF"
        ],
        "find_images 应按自然序递归返回图片（忽略 txt/pdf）"
    );
    assert!(found.iter().all(|p| p.is_file()));
    assert!(
        found.iter().any(|p| p.ends_with(Path::new("sub").join("img2.png"))),
        "应递归进入子目录"
    );
    for p in &found {
        let n = p.file_name().unwrap().to_string_lossy().to_string();
        assert!(n != "notes.txt" && n != "doc.pdf", "非图片不应出现在结果中：{n}");
    }

    // 不存在 / 空目录 → 空列表
    assert!(find_images(&tmp_root().join("no_such_dir_imageops")).is_empty());
    let empty = fresh_dir("find_images_empty");
    assert!(find_images(&empty).is_empty());
}

#[test]
fn convert_all_six_formats() {
    let src = assets().join("rgba.png");
    let root = fresh_dir("out_six");
    let cancel = AtomicBool::new(false);
    let mut outputs: Vec<PathBuf> = Vec::new();

    for target in OUT_FORMATS {
        let out_dir = root.join(target);
        let mut calls: Vec<(usize, usize, String)> = Vec::new();
        let (ok, errors) = convert_images(
            std::slice::from_ref(&src),
            &out_dir,
            target,
            &mut |i, t, n| calls.push((i, t, n.to_string())),
            &cancel,
        );
        assert_eq!(ok, 1, "target={target} errors={errors:?}");
        assert!(errors.is_empty(), "target={target} errors={errors:?}");
        assert_eq!(
            calls,
            vec![(1usize, 1usize, "rgba.png".to_string())],
            "target={target} 的 progress 参数"
        );

        let out = out_dir.join(format!("rgba.{target}"));
        assert!(out.is_file(), "缺少输出 {}", out.display());
        outputs.push(out);
    }

    let expected_formats = [
        ImageFormat::Png,
        ImageFormat::Jpeg,
        ImageFormat::WebP,
        ImageFormat::Bmp,
        ImageFormat::Tiff,
        ImageFormat::Gif,
    ];
    for (i, target) in OUT_FORMATS.iter().enumerate() {
        let out = &outputs[i];
        let guessed = image::ImageReader::open(out)
            .unwrap()
            .with_guessed_format()
            .unwrap()
            .format();
        assert_eq!(guessed, Some(expected_formats[i]), "target={target} 输出魔数格式不符");
        let img = decode(out);
        assert_eq!(img.dimensions(), (64, 48), "target={target} 输出尺寸应为 64x48");
    }

    // --- png：透明 / 半透明原样保留 ---
    let png = decode(&outputs[0]);
    assert_eq!(px(&png, 8, 8), [255, 0, 0, 255]);
    assert_eq!(px(&png, 48, 8)[3], 0, "png 透明区应保留 alpha=0");
    assert_eq!(px(&png, 8, 32), [0, 255, 0, 128]);
    assert_eq!(px(&png, 48, 32), [0, 0, 255, 255]);

    // --- jpg：透明铺白；半透明绿与白混合 ---
    let jpg = decode(&outputs[1]);
    assert!(!jpg.color().has_alpha(), "jpg 输出不应带 alpha");
    assert_rgb(px(&jpg, 8, 8), [255, 0, 0], 25, "jpg 红色块");
    assert_rgb(px(&jpg, 48, 8), [255, 255, 255], 16, "jpg 透明区应铺白");
    assert_rgb(px(&jpg, 8, 32), [127, 255, 127], 30, "jpg 半透明绿应铺白");
    assert_rgb(px(&jpg, 48, 32), [0, 0, 255], 25, "jpg 蓝色块");

    // --- bmp：透明铺白（无损，精确） ---
    let bmp = decode(&outputs[3]);
    assert_eq!(px(&bmp, 8, 8), [255, 0, 0, 255]);
    assert_eq!(px(&bmp, 48, 8), [255, 255, 255, 255], "bmp 透明区应铺白");
    assert_eq!(px(&bmp, 8, 32), [127, 255, 127, 255], "bmp 半透明绿应铺白");
    assert_eq!(px(&bmp, 48, 32), [0, 0, 255, 255]);

    // --- tiff / webp：保留透明与半透明 ---
    let tiff = decode(&outputs[4]);
    assert_eq!(px(&tiff, 8, 8), [255, 0, 0, 255]);
    assert_eq!(px(&tiff, 48, 8)[3], 0, "tiff 透明区应保留 alpha=0");
    assert_eq!(px(&tiff, 8, 32), [0, 255, 0, 128]);
    assert_eq!(px(&tiff, 48, 32), [0, 0, 255, 255]);

    let webp = decode(&outputs[2]);
    assert_eq!(px(&webp, 8, 8), [255, 0, 0, 255]);
    assert_eq!(px(&webp, 48, 8)[3], 0, "webp 透明区应保留 alpha=0");
    assert_eq!(px(&webp, 8, 32), [0, 255, 0, 128]);
    assert_eq!(px(&webp, 48, 32), [0, 0, 255, 255]);

    // --- gif：可正常解码，红色块仍为红 ---
    let gif = decode(&outputs[5]);
    let red = px(&gif, 8, 8);
    assert!(
        red[0] > 180 && red[1] < 80 && red[2] < 80,
        "gif 红色块实际 {red:?}"
    );

    // --- PIL 能正常打开全部 6 种输出，格式/尺寸正确、且都是单帧 ---
    let refs: Vec<&Path> = outputs.iter().map(|p| p.as_path()).collect();
    let pil = pil_info(&root, &refs);
    let pil_formats = ["PNG", "JPEG", "WEBP", "BMP", "TIFF", "GIF"];
    for i in 0..6 {
        assert_eq!(
            pil[i]["format"].as_str(),
            Some(pil_formats[i]),
            "PIL 识别的格式（target={}）",
            OUT_FORMATS[i]
        );
        assert_eq!(
            pil[i]["size"],
            serde_json::json!([64, 48]),
            "PIL 尺寸（target={}）",
            OUT_FORMATS[i]
        );
        assert_eq!(
            pil[i]["frames"].as_u64(),
            Some(1),
            "转换输出不应是动图（target={}）",
            OUT_FORMATS[i]
        );
    }
    // PIL 看到的 alpha 通道：png/tiff/webp 应保留透明，jpg/bmp 为 RGB
    for (i, expect_alpha) in [(0usize, true), (1, false), (2, true), (3, false), (4, true)] {
        let mode = pil[i]["mode"].as_str().unwrap();
        assert_eq!(
            mode.contains('A') || mode == "RGBA",
            expect_alpha,
            "PIL mode 应为{}带 alpha：{}",
            if expect_alpha { "" } else { "不" },
            mode
        );
    }
}

#[test]
fn transparent_sources_flatten_to_white_for_jpg_and_bmp() {
    let assets = assets();
    let root = fresh_dir("out_transparent");
    let cancel = AtomicBool::new(false);
    let mut noop = |_: usize, _: usize, _: &str| {};

    // --- 透明 GIF → BMP：左半透明铺白、右半红；→ PNG 保留透明 ---
    let gif = assets.join("transparent.gif");
    let (ok, errs) = convert_images(std::slice::from_ref(&gif), &root.join("gif_bmp"), "bmp", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "transparent.gif→bmp: {errs:?}");
    let bmp = decode(&root.join("gif_bmp").join("transparent.bmp"));
    assert_eq!(bmp.dimensions(), (32, 32));
    assert_eq!(px(&bmp, 4, 16), [255, 255, 255, 255], "透明 GIF 左半应铺白");
    assert_eq!(px(&bmp, 24, 16), [255, 0, 0, 255], "透明 GIF 右半应保持红");

    let (ok, errs) = convert_images(std::slice::from_ref(&gif), &root.join("gif_png"), "png", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "transparent.gif→png: {errs:?}");
    let gpng = decode(&root.join("gif_png").join("transparent.png"));
    assert_eq!(px(&gpng, 4, 16)[3], 0, "透明 GIF→PNG 应保留透明");
    assert_eq!(px(&gpng, 24, 16), [255, 0, 0, 255]);

    let (ok, errs) = convert_images(std::slice::from_ref(&gif), &root.join("gif_jpg"), "jpg", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "transparent.gif→jpg: {errs:?}");
    let gjpg = decode(&root.join("gif_jpg").join("transparent.jpg"));
    assert_rgb(px(&gjpg, 4, 16), [255, 255, 255], 16, "透明 GIF→JPG 左半应铺白");
    assert_rgb(px(&gjpg, 24, 16), [255, 0, 0], 25, "透明 GIF→JPG 右半应红");

    // --- RGBA TIFF → BMP：透明铺白、半透明绿铺白、红/蓝保留 ---
    let tiff = assets.join("rgba.tiff");
    let (ok, errs) = convert_images(std::slice::from_ref(&tiff), &root.join("tiff_bmp"), "bmp", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "rgba.tiff→bmp: {errs:?}");
    let tbmp = decode(&root.join("tiff_bmp").join("rgba.bmp"));
    assert_eq!(tbmp.dimensions(), (50, 40));
    assert_eq!(px(&tbmp, 5, 5), [255, 0, 0, 255]);
    assert_eq!(px(&tbmp, 35, 5), [127, 255, 127, 255], "TIFF 半透明绿应铺白");
    assert_eq!(px(&tbmp, 5, 30), [255, 255, 255, 255], "TIFF 透明区应铺白");
    assert_eq!(px(&tbmp, 40, 35), [0, 0, 255, 255]);

    // TIFF → PNG 保留 alpha
    let (ok, errs) = convert_images(std::slice::from_ref(&tiff), &root.join("tiff_png"), "png", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "rgba.tiff→png: {errs:?}");
    let tpng = decode(&root.join("tiff_png").join("rgba.png"));
    assert_eq!(px(&tpng, 5, 30)[3], 0);
    assert_eq!(px(&tpng, 35, 5), [0, 255, 0, 128]);

    // --- RGBA WEBP → BMP：左侧透明铺白、右侧紫 (128,0,255) ---
    let webp = assets.join("rgba.webp");
    let (ok, errs) = convert_images(std::slice::from_ref(&webp), &root.join("webp_bmp"), "bmp", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "rgba.webp→bmp: {errs:?}");
    let wbmp = decode(&root.join("webp_bmp").join("rgba.bmp"));
    assert_eq!(wbmp.dimensions(), (60, 40));
    assert_eq!(px(&wbmp, 10, 20), [255, 255, 255, 255], "WEBP 透明区应铺白");
    assert_eq!(px(&wbmp, 45, 20), [128, 0, 255, 255]);

    // WEBP → PNG 保留透明
    let (ok, errs) = convert_images(std::slice::from_ref(&webp), &root.join("webp_png"), "png", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "rgba.webp→png: {errs:?}");
    let wpng = decode(&root.join("webp_png").join("rgba.png"));
    assert_eq!(px(&wpng, 10, 20)[3], 0);
    assert_eq!(px(&wpng, 45, 20), [128, 0, 255, 255]);

    // --- 无 alpha 的 L 灰度 PNG → JPG：尺寸保持、灰度值约 128 ---
    let (ok, errs) = convert_images(&[assets.join("gray.png")], &root.join("gray_jpg"), "jpg", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "gray.png→jpg: {errs:?}");
    let gray = decode(&root.join("gray_jpg").join("gray.jpg"));
    assert_eq!(gray.dimensions(), (32, 24));
    assert_rgb(px(&gray, 16, 12), [128, 128, 128], 8, "灰度图→JPG 应保持灰度");
}

#[test]
fn animated_images_use_first_frame() {
    let assets = assets();
    let root = fresh_dir("out_anim");
    let cancel = AtomicBool::new(false);
    let mut noop = |_: usize, _: usize, _: &str| {};

    // --- anim.gif → png：首帧红色 ---
    let (ok, errs) = convert_images(&[assets.join("anim.gif")], &root.join("gif_png"), "png", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "anim.gif→png: {errs:?}");
    let gif_png = decode(&root.join("gif_png").join("anim.png"));
    assert_eq!(gif_png.dimensions(), (24, 24));
    assert_eq!(px(&gif_png, 12, 12), [255, 0, 0, 255], "anim.gif 首帧应为红");

    // --- anim.gif → gif：单帧、首帧红色 ---
    let out_gif = root.join("gif_gif").join("anim.gif");
    let (ok, errs) = convert_images(&[assets.join("anim.gif")], &root.join("gif_gif"), "gif", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "anim.gif→gif: {errs:?}");
    let pil = pil_info(&root.join("gif_gif"), &[out_gif.as_path()]);
    assert_eq!(pil[0]["frames"].as_u64(), Some(1), "动图转 GIF 应只保留首帧");
    let d = decode(&out_gif);
    let c = px(&d, 12, 12);
    assert!(c[0] > 180 && c[1] < 80 && c[2] < 80, "anim.gif→gif 首帧应为红，实际 {c:?}");

    // --- anim.webp → png：首帧红色 ---
    let (ok, errs) = convert_images(&[assets.join("anim.webp")], &root.join("webp_png"), "png", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "anim.webp→png: {errs:?}");
    let webp_png = decode(&root.join("webp_png").join("anim.png"));
    assert_eq!(webp_png.dimensions(), (24, 24));
    let c = px(&webp_png, 12, 12);
    assert!(c[0] > 200 && c[1] < 60 && c[2] < 60, "anim.webp 首帧应为红，实际 {c:?}");

    // --- anim.gif → jpg：首帧红色 ---
    let (ok, errs) = convert_images(&[assets.join("anim.gif")], &root.join("gif_jpg"), "jpg", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "anim.gif→jpg: {errs:?}");
    let gj = decode(&root.join("gif_jpg").join("anim.jpg"));
    assert_eq!(gj.dimensions(), (24, 24));
    assert_rgb(px(&gj, 12, 12), [255, 0, 0], 30, "anim.gif→jpg 首帧应为红");
}

#[test]
fn exif_orientation_is_applied() {
    let assets = assets();
    let root = fresh_dir("out_exif");
    let cancel = AtomicBool::new(false);
    let mut noop = |_: usize, _: usize, _: &str| {};

    // exif6.jpg：原始 40x20（左红右蓝），orientation=6 顺时针 90° → 20x40，上红下蓝
    let (ok, errs) = convert_images(&[assets.join("exif6.jpg")], &root.join("exif6_png"), "png", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "exif6.jpg→png: {errs:?}");
    let p = decode(&root.join("exif6_png").join("exif6.png"));
    assert_eq!(p.dimensions(), (20, 40), "EXIF orientation 6 应旋转为 20x40");
    let top = px(&p, 10, 6);
    let bottom = px(&p, 10, 34);
    assert!(top[0] > 150 && top[2] < 100, "orientation 6 上半应为红，实际 {top:?}");
    assert!(bottom[2] > 150 && bottom[0] < 100, "orientation 6 下半应为蓝，实际 {bottom:?}");

    // exif6.jpg → jpg：同样转正
    let (ok, errs) = convert_images(&[assets.join("exif6.jpg")], &root.join("exif6_jpg"), "jpg", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "exif6.jpg→jpg: {errs:?}");
    let j = decode(&root.join("exif6_jpg").join("exif6.jpg"));
    assert_eq!(j.dimensions(), (20, 40), "EXIF 转正后的 JPG 应为 20x40");
    assert_rgb(px(&j, 10, 6), [255, 0, 0], 30, "orientation 6 上半应为红");
    assert_rgb(px(&j, 10, 34), [0, 0, 255], 30, "orientation 6 下半应为蓝");

    // exif3.jpg：orientation=3 → 180°，尺寸 40x20 不变，左右颜色互换
    let (ok, errs) = convert_images(&[assets.join("exif3.jpg")], &root.join("exif3_png"), "png", &mut noop, &cancel);
    assert_eq!((ok, errs.len()), (1, 0), "exif3.jpg→png: {errs:?}");
    let q = decode(&root.join("exif3_png").join("exif3.png"));
    assert_eq!(q.dimensions(), (40, 20));
    let left = px(&q, 5, 10);
    let right = px(&q, 35, 10);
    assert!(left[2] > 150 && left[0] < 100, "orientation 3 左侧应为蓝，实际 {left:?}");
    assert!(right[0] > 150 && right[2] < 100, "orientation 3 右侧应为红，实际 {right:?}");
}

#[test]
fn images_to_pdf_pages_sizes_and_render() {
    let src_dir = assets().join("pdf");
    let images = find_images(&src_dir);
    let names: Vec<String> = images
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        vec![
            "01_red.png",
            "02_wide_green.png",
            "03_blue.png",
            "04_exif6.jpg",
            "05_transparent.png"
        ],
        "PDF 源图应按自然序排列"
    );

    let out_dir = fresh_dir("out_pdf");
    let out = out_dir.join("merged.pdf");
    let cancel = AtomicBool::new(false);
    let mut calls: Vec<(usize, usize, String)> = Vec::new();
    let n = images_to_pdf(
        &images,
        &out,
        &mut |i, t, n| calls.push((i, t, n.to_string())),
        &cancel,
    )
    .unwrap_or_else(|e| panic!("images_to_pdf 失败：{e}"));
    assert_eq!(n, 5, "返回页数");
    assert_eq!(
        calls,
        vec![
            (1, 5, "01_red.png".to_string()),
            (2, 5, "02_wide_green.png".to_string()),
            (3, 5, "03_blue.png".to_string()),
            (4, 5, "04_exif6.jpg".to_string()),
            (5, 5, "05_transparent.png".to_string()),
        ],
        "progress 应每页一次，参数为 (idx_1based, total, 源 basename)"
    );
    assert!(out.is_file(), "PDF 未生成");
    assert!(fs::metadata(&out).unwrap().len() > 1000, "PDF 太小，疑似空文件");

    // lopdf 也能读出 5 页
    let doc = lopdf::Document::load(&out).expect("lopdf 打开 PDF");
    assert_eq!(doc.get_pages().len(), 5, "lopdf 页数");

    // PyMuPDF：页数、MediaBox、图像数、渲染像素
    let info = verify_pdf(&out_dir, &out);
    assert_eq!(info["page_count"].as_u64(), Some(5), "fitz 页数");
    let pages = info["pages"].as_array().expect("pages 数组");
    assert_eq!(pages.len(), 5);

    let expected = [
        (75.0, 37.5),
        (595.0, 297.5),
        (450.0, 600.0),
        (15.0, 30.0),
        (75.0, 37.5),
    ];
    for (i, (ew, eh)) in expected.iter().enumerate() {
        let p = &pages[i];
        let w = p["width"].as_f64().unwrap();
        let h = p["height"].as_f64().unwrap();
        assert!((w - ew).abs() < 0.05, "第 {} 页宽 {w} != {ew}", i + 1);
        assert!((h - eh).abs() < 0.05, "第 {} 页高 {h} != {eh}", i + 1);
        assert!(
            p["images"].as_u64().unwrap() >= 1,
            "第 {} 页没有图像 XObject",
            i + 1
        );
        let pix = p["pix"].as_array().unwrap();
        let pix_w = pix[0].as_u64().unwrap() as f64;
        let pix_h = pix[1].as_u64().unwrap() as f64;
        let nonwhite = p["nonwhite"].as_u64().unwrap() as f64;
        assert!(
            nonwhite > pix_w * pix_h * 0.25,
            "第 {} 页渲染几乎为空：nonwhite={nonwhite} / {}",
            i + 1,
            pix_w * pix_h
        );
    }

    // 页序 + 颜色：第 1 页红（100x50 → 75x37.5）
    assert_rgb_json(&pages[0]["center"], [255, 0, 0], 10, "PDF 第 1 页中心应为红");
    // 第 2 页 1000x500 绿 → 宽缩到 595，高 297.5
    assert_rgb_json(&pages[1]["center"], [0, 200, 0], 15, "PDF 第 2 页中心应为绿");
    // 第 3 页 600x800 蓝 → 450x600
    assert_rgb_json(&pages[2]["center"], [0, 0, 255], 15, "PDF 第 3 页中心应为蓝");
    // 第 4 页 exif6 转正后 20x40 → 15x30，上红下蓝
    assert_rgb_json(&pages[3]["tl"], [255, 0, 0], 20, "PDF 第 4 页上半应为红");
    assert_rgb_json(&pages[3]["bl"], [0, 0, 255], 20, "PDF 第 4 页下半应为蓝");
    // 第 5 页 100x50：左半透明铺白，右半 (0,128,255) → 75x37.5
    assert_rgb_json(&pages[4]["tl"], [255, 255, 255], 3, "PDF 第 5 页左上透明区应为白");
    assert_rgb_json(&pages[4]["bl"], [255, 255, 255], 3, "PDF 第 5 页左下透明区应为白");
    assert_rgb_json(&pages[4]["tr"], [0, 128, 255], 8, "PDF 第 5 页右上应为蓝");
    assert_rgb_json(&pages[4]["br"], [0, 128, 255], 8, "PDF 第 5 页右下应为蓝");
}

#[test]
fn convert_errors_progress_and_invalid_target() {
    let assets = assets();
    let root = fresh_dir("out_errors");
    let cancel = AtomicBool::new(false);

    // --- 非法目标格式：不处理任何文件、不回调 progress ---
    let mut calls = 0usize;
    let (ok, errors) = convert_images(
        &[assets.join("small.png")],
        &root.join("bad"),
        "pdf",
        &mut |_, _, _| calls += 1,
        &cancel,
    );
    assert_eq!(ok, 0);
    assert_eq!(errors, vec!["不支持的目标格式：pdf".to_string()]);
    assert_eq!(calls, 0, "非法目标不应回调 progress");
    assert!(!root.join("bad").join("small.pdf").exists());

    let (ok, errors) = convert_images(
        &[assets.join("small.png")],
        &root.join("bad2"),
        "JPEG",
        &mut |_, _, _| {},
        &cancel,
    );
    assert_eq!(ok, 0);
    assert_eq!(errors, vec!["不支持的目标格式：JPEG".to_string()]);

    // --- 混合成功/失败：每个文件都回调一次 progress，错误串为 {basename}：{err}（全角冒号） ---
    let imgs = vec![
        assets.join("small.png"),
        assets.join("broken.png"),
        assets.join("empty.jpg"),
        assets.join("plain.bmp"),
    ];
    let out_dir = root.join("mixed");
    let mut calls: Vec<(usize, usize, String)> = Vec::new();
    let (ok, errors) = convert_images(
        &imgs,
        &out_dir,
        "png",
        &mut |i, t, n| calls.push((i, t, n.to_string())),
        &cancel,
    );
    assert_eq!(ok, 2, "errors={errors:?}");
    assert_eq!(errors.len(), 2, "errors={errors:?}");
    assert_eq!(
        calls,
        vec![
            (1, 4, "small.png".to_string()),
            (2, 4, "broken.png".to_string()),
            (3, 4, "empty.jpg".to_string()),
            (4, 4, "plain.bmp".to_string()),
        ],
        "失败文件也要回调 progress"
    );
    for (err, name) in errors.iter().zip(["broken.png", "empty.jpg"]) {
        let prefix = format!("{name}：");
        assert!(err.starts_with(&prefix), "错误串应以 {prefix:?} 开头，实际 {err:?}");
        assert!(err.len() > prefix.len(), "错误串缺少原因：{err:?}");
        assert!(
            !err.starts_with(&format!("{name}:")),
            "必须使用全角冒号：{err:?}"
        );
        assert!(err.contains('：'));
    }
    assert!(out_dir.join("small.png").is_file());
    assert!(out_dir.join("plain.png").is_file(), "plain.bmp 应输出为 plain.png");
    assert!(!out_dir.join("broken.png").exists(), "失败项不应留下输出文件");
    assert!(!out_dir.join("empty.png").exists(), "失败项不应留下输出文件");

    // --- 大写 target 也接受，输出扩展名小写 ---
    let (ok, errors) = convert_images(
        &[assets.join("small.png")],
        &root.join("upper"),
        "PNG",
        &mut |_, _, _| {},
        &cancel,
    );
    assert_eq!((ok, errors.len()), (1, 0), "{errors:?}");
    assert!(root.join("upper").join("small.png").is_file());
}

#[test]
fn cancel_and_empty_page_handling() {
    let assets = assets();
    let root = fresh_dir("out_cancel");

    // --- convert_images：预置 cancel=true → 什么都不做 ---
    let cancel = AtomicBool::new(true);
    let mut calls = 0usize;
    let (ok, errors) = convert_images(
        &[assets.join("small.png"), assets.join("plain.jpg")],
        &root.join("conv_preset"),
        "png",
        &mut |_, _, _| calls += 1,
        &cancel,
    );
    assert_eq!((ok, errors.len(), calls), (0, 0, 0));
    assert!(!root.join("conv_preset").join("small.png").exists());
    assert!(!root.join("conv_preset").join("plain.png").exists());

    // --- convert_images：第一张后取消 ---
    let cancel = AtomicBool::new(false);
    let mut calls: Vec<(usize, usize, String)> = Vec::new();
    let imgs = vec![
        assets.join("small.png"),
        assets.join("plain.jpg"),
        assets.join("plain.bmp"),
    ];
    let (ok, errors) = convert_images(
        &imgs,
        &root.join("conv_after_first"),
        "png",
        &mut |i, t, n| {
            calls.push((i, t, n.to_string()));
            cancel.store(true, Ordering::SeqCst);
        },
        &cancel,
    );
    assert_eq!(ok, 1, "errors={errors:?}");
    assert!(errors.is_empty());
    assert_eq!(
        calls,
        vec![(1, 3, "small.png".to_string())],
        "取消后不应再回调 progress"
    );
    assert!(root.join("conv_after_first").join("small.png").is_file());
    assert!(!root.join("conv_after_first").join("plain.png").exists());

    // --- images_to_pdf：空列表 → 0 页错误，不写文件 ---
    let cancel = AtomicBool::new(false);
    let mut calls = 0usize;
    let out_empty = root.join("empty.pdf");
    let err = images_to_pdf(&[], &out_empty, &mut |_, _, _| calls += 1, &cancel).unwrap_err();
    assert_eq!(err, "没有生成任何页面（可能已取消）");
    assert_eq!(calls, 0);
    assert!(!out_empty.exists(), "0 页时不应写出 PDF");

    // --- images_to_pdf：预置 cancel=true → 0 页错误，不写文件 ---
    let cancel = AtomicBool::new(true);
    let mut calls = 0usize;
    let out_preset = root.join("preset.pdf");
    let imgs = vec![
        assets.join("pdf").join("01_red.png"),
        assets.join("pdf").join("02_wide_green.png"),
    ];
    let err = images_to_pdf(&imgs, &out_preset, &mut |_, _, _| calls += 1, &cancel).unwrap_err();
    assert_eq!(err, "没有生成任何页面（可能已取消）");
    assert_eq!(calls, 0);
    assert!(!out_preset.exists(), "取消时不应写出 PDF");

    // --- images_to_pdf：第一张后取消 → 1 页 PDF ---
    let cancel = AtomicBool::new(false);
    let mut calls: Vec<(usize, usize, String)> = Vec::new();
    let imgs = vec![
        assets.join("pdf").join("01_red.png"),
        assets.join("pdf").join("02_wide_green.png"),
        assets.join("pdf").join("03_blue.png"),
    ];
    let out_partial = root.join("partial.pdf");
    let n = images_to_pdf(
        &imgs,
        &out_partial,
        &mut |i, t, n| {
            calls.push((i, t, n.to_string()));
            cancel.store(true, Ordering::SeqCst);
        },
        &cancel,
    )
    .expect("部分取消仍应成功");
    assert_eq!(n, 1);
    assert_eq!(calls, vec![(1, 3, "01_red.png".to_string())]);
    assert!(out_partial.is_file());
    let doc = lopdf::Document::load(&out_partial).expect("打开部分取消的 PDF");
    assert_eq!(doc.get_pages().len(), 1, "取消后应只有已完成的 1 页");

    // --- images_to_pdf：坏图 → Err 带 {basename}： 前缀，不写输出 ---
    let cancel = AtomicBool::new(false);
    let out_bad = root.join("bad.pdf");
    let err = images_to_pdf(
        &[assets.join("pdf").join("01_red.png"), assets.join("broken.png")],
        &out_bad,
        &mut |_, _, _| {},
        &cancel,
    )
    .unwrap_err();
    assert!(
        err.starts_with("broken.png："),
        "错误串应以 broken.png： 开头：{err:?}"
    );
    assert!(!err.starts_with("broken.png:"), "必须是全角冒号：{err:?}");
    assert!(!out_bad.exists(), "失败时不应留下半成品 PDF");
}

// ============================ 内嵌 Python 脚本 ============================

const GEN_ASSETS_PY: &str = r##"# -*- coding: utf-8 -*-
"""Generate image fixtures for test_imageops.rs (Pillow)."""
import os, shutil, sys
from PIL import Image

out = sys.argv[1]
if os.path.isdir(out):
    shutil.rmtree(out)
os.makedirs(os.path.join(out, 'scan', 'sub'), exist_ok=True)
os.makedirs(os.path.join(out, 'pdf'), exist_ok=True)

def p(*parts):
    return os.path.join(out, *parts)

# --- rgba.png 64x48: quadrants red / transparent / semi-green / blue ---
im = Image.new('RGBA', (64, 48), (255, 255, 255, 0))
px = im.load()
for y in range(48):
    for x in range(64):
        if x < 32 and y < 24:
            px[x, y] = (255, 0, 0, 255)
        elif x >= 32 and y < 24:
            px[x, y] = (255, 255, 255, 0)
        elif x < 32 and y >= 24:
            px[x, y] = (0, 255, 0, 128)
        else:
            px[x, y] = (0, 0, 255, 255)
im.save(p('rgba.png'))

# --- transparent.gif 32x32: left half transparent, right half red ---
g = Image.new('P', (32, 32), 0)
g.putpalette([255, 255, 255, 255, 0, 0] + [0] * (256 * 3 - 6))
for y in range(32):
    for x in range(16, 32):
        g.putpixel((x, y), 1)
g.save(p('transparent.gif'), transparency=0)

# --- anim.gif 24x24: 3 frames red / green / blue ---
frames = [Image.new('RGB', (24, 24), c) for c in [(255, 0, 0), (0, 255, 0), (0, 0, 255)]]
frames[0].save(p('anim.gif'), save_all=True, append_images=frames[1:], duration=100, loop=0)

# --- plain.jpg 80x60 orange ---
Image.new('RGB', (80, 60), (255, 128, 0)).save(p('plain.jpg'), quality=95)

# --- plain.bmp 40x30 teal ---
Image.new('RGB', (40, 30), (0, 128, 128)).save(p('plain.bmp'))

# --- rgba.tiff 50x40: RGBA with transparent quadrant / semi alpha ---
t = Image.new('RGBA', (50, 40), (255, 255, 255, 0))
tp = t.load()
for y in range(40):
    for x in range(50):
        if x < 25 and y < 20:
            tp[x, y] = (255, 0, 0, 255)
        elif x >= 25 and y >= 20:
            tp[x, y] = (0, 0, 255, 255)
        elif x >= 25 and y < 20:
            tp[x, y] = (0, 255, 0, 128)
        else:
            tp[x, y] = (255, 255, 255, 0)
t.save(p('rgba.tiff'))

# --- rgba.webp 60x40: left transparent, right purple (lossless) ---
w = Image.new('RGBA', (60, 40), (0, 0, 0, 0))
wp = w.load()
for y in range(40):
    for x in range(60):
        if x < 30:
            wp[x, y] = (255, 255, 255, 0)
        else:
            wp[x, y] = (128, 0, 255, 255)
w.save(p('rgba.webp'), lossless=True)

# --- anim.webp 24x24: 3 frames red / green / blue (lossless) ---
af = [Image.new('RGBA', (24, 24), c) for c in [(255, 0, 0, 255), (0, 255, 0, 255), (0, 0, 255, 255)]]
af[0].save(p('anim.webp'), save_all=True, append_images=af[1:], duration=100, loop=0, lossless=True)

# --- exif6.jpg 40x20 raw: left red / right blue, orientation 6 (rotate 90 CW) ---
e = Image.new('RGB', (40, 20))
ep = e.load()
for y in range(20):
    for x in range(40):
        ep[x, y] = (255, 0, 0) if x < 20 else (0, 0, 255)
exif = Image.Exif()
exif[274] = 6
e.save(p('exif6.jpg'), exif=exif, quality=95)

# --- exif3.jpg 40x20 raw: left red / right blue, orientation 3 (rotate 180) ---
exif3 = Image.Exif()
exif3[274] = 3
e.save(p('exif3.jpg'), exif=exif3, quality=95)

# --- misc single images ---
Image.new('RGB', (1000, 500), (0, 200, 0)).save(p('wide.png'))
Image.new('RGB', (100, 50), (255, 0, 0)).save(p('small.png'))
Image.new('RGB', (600, 800), (0, 0, 255)).save(p('portrait.png'))
Image.new('L', (32, 24), 128).save(p('gray.png'))
Image.new('RGB', (60, 40), (0, 200, 100)).save(p('rgb.webp'), lossless=True)

# --- transparent_half.png 100x50: left transparent, right (0,128,255) ---
th = Image.new('RGBA', (100, 50), (0, 0, 0, 0))
thp = th.load()
for y in range(50):
    for x in range(100):
        if x >= 50:
            thp[x, y] = (0, 128, 255, 255)
th.save(p('transparent_half.png'))

# --- broken / empty inputs for error-path tests ---
with open(p('broken.png'), 'wb') as f:
    f.write(b'this is definitely not a png image')
with open(p('empty.jpg'), 'wb') as f:
    f.write(b'')

# --- scan dir: natural sort + recursion + ignored extensions ---
for name, color in [('10.png', (255, 0, 0)), ('2.png', (0, 255, 0)), ('1.png', (0, 0, 255))]:
    Image.new('RGB', (8, 8), color).save(p('scan', name))
for name in ['img1.png', 'img10.png', 'img2.png']:
    Image.new('RGB', (8, 8), (9, 9, 9)).save(p('scan', 'sub', name))
Image.new('RGB', (8, 8), (200, 200, 0)).save(p('scan', 'upper.GIF'))
with open(p('scan', 'notes.txt'), 'w', encoding='utf-8') as f:
    f.write('not an image')
with open(p('scan', 'doc.pdf'), 'wb') as f:
    f.write(b'%PDF-1.4 fake')

# --- pdf page sources, natural order 01..05 ---
Image.new('RGB', (100, 50), (255, 0, 0)).save(p('pdf', '01_red.png'))
Image.new('RGB', (1000, 500), (0, 200, 0)).save(p('pdf', '02_wide_green.png'))
Image.new('RGB', (600, 800), (0, 0, 255)).save(p('pdf', '03_blue.png'))
exif6 = Image.Exif()
exif6[274] = 6
e.save(p('pdf', '04_exif6.jpg'), exif=exif6, quality=95)
th.save(p('pdf', '05_transparent.png'))

print('generated', sum(len(fs) for _, _, fs in os.walk(out)), 'files under', out)
"##;

const VERIFY_PIL_PY: &str = r##"# -*- coding: utf-8 -*-
import sys, json
from PIL import Image

res = []
for p in sys.argv[1:]:
    im = Image.open(p)
    im.load()
    res.append({
        'path': p,
        'format': im.format,
        'mode': im.mode,
        'size': list(im.size),
        'frames': getattr(im, 'n_frames', 1),
    })
print(json.dumps(res))
"##;

const VERIFY_PDF_PY: &str = r##"# -*- coding: utf-8 -*-
import sys, json
import fitz

doc = fitz.open(sys.argv[1])
pages = []
for page in doc:
    pix = page.get_pixmap(matrix=fitz.Matrix(2, 2), alpha=False)
    w, h = pix.width, pix.height
    n = pix.n
    data = pix.samples

    def sample(fx, fy):
        x = min(w - 1, max(0, int(w * fx)))
        y = min(h - 1, max(0, int(h * fy)))
        off = (y * w + x) * n
        return [data[off], data[off + 1], data[off + 2]]

    nonwhite = 0
    for off in range(0, len(data), n):
        if data[off] < 245 or data[off + 1] < 245 or data[off + 2] < 245:
            nonwhite += 1
    pages.append({
        'width': round(page.rect.width, 4),
        'height': round(page.rect.height, 4),
        'images': len(page.get_images(full=True)),
        'pix': [w, h],
        'nonwhite': nonwhite,
        'tl': sample(0.25, 0.25),
        'tr': sample(0.75, 0.25),
        'bl': sample(0.25, 0.75),
        'br': sample(0.75, 0.75),
        'center': sample(0.5, 0.5),
    })
print(json.dumps({'page_count': doc.page_count, 'pages': pages}))
"##;
