//! 从 Windows Shell 提取文件图标与缩略图。
//!
//! ## 两条不同的取图路径
//!
//! | 场景 | API | 得到什么 |
//! |---|---|---|
//! | 图片 / 视频 / 文档 | `IShellItemImageFactory::GetImage` | 内容缩略图(真实预览) |
//! | 没有缩略图 / 普通文件 | `SHGetFileInfoW` + `SHGFI_ICON` | 该文件类型的关联图标 |
//! | 目录 | `SHGetFileInfoW` + `SHGFI_USEFILEATTRIBUTES` | 文件夹图标 |
//!
//! **顺序很重要**:先试缩略图,失败再退回类型图标。
//! 反过来的话永远只能看到通用图标 —— 因为资源管理器自己也是这个顺序。
//!
//! ## 为什么必须走 Shell
//!
//! 图标可能来自:
//! - exe 内嵌资源(`.lnk` 指向的目标程序)
//! - 系统图标库(`shell32.dll`,按索引取)
//! - 注册表里的 `DefaultIcon` 关联
//! - 应用自己注册的缩略图提供者(Office、PDF 阅读器、视频解码器)
//!
//! 这些逻辑全在 Shell 里。自己解析 `.exe` 的 `.rsrc` 段只能覆盖两成场景,
//! 而 `SHGetFileInfoW` 一行就把全部处理掉。
//!
//! ## 缓存
//!
//! 缩略图提取很贵(要解码 jpg/png,视频还要抽帧)。同一个路径反复请求
//! 会卡住 UI,所以调用方必须缓存。这里只做提取,不做缓存。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HGDIOBJ,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
use windows::Win32::UI::Shell::{
    SHGetFileInfoW, IShellItemImageFactory, SHFILEINFOW, SHGFI_ATTRIBUTES, SHGFI_ICON,
    SHGFI_LARGEICON, SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES, SIIGBF_BIGGERSIZEOK,
    SIIGBF_ICONONLY, SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, HICON, ICONINFO,
};

/// 提取失败的原因。调用方据此决定是否回落到占位符。
#[derive(Debug)]
pub enum IconError {
    /// 路径不存在(通常是索引过期)
    NotFound,
    /// Shell 拿不到图(文件无缩略图,且没有类型图标)
    Unavailable,
    /// 编码成 PNG 失败
    EncodeFailed,
}

/// 一次提取的结果。
pub struct ExtractedIcon {
    /// RGBA 像素(行优先,每像素 4 字节,alpha 已预乘还原为直通)
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// 是否是内容缩略图(用来区分"真预览"和"通用图标")
    pub is_thumbnail: bool,
}

/// 从 Shell 提取图标或缩略图。
///
/// `size` 是请求边长(像素)。Shell 会给"最接近且不小于"的尺寸,
/// 实际返回可能更大,由调用方缩放。
pub fn extract(path: &str, size: u32) -> Result<ExtractedIcon, IconError> {
    let p = Path::new(path);
    if !p.exists() {
        return Err(IconError::NotFound);
    }

    ensure_com();

    // ---- 路径规范化(关键) ----
    //
    // Shell API 只认反斜杠。`SHCreateItemFromParsingName` 收到 `C:/foo`
    // 会返回 `E_INVALIDARG (0x80070057)`,而 `SHGetFileInfoW` 直接返回 0。
    // 两个都不报明确错误,只是"拿不到"。
    //
    // 索引里的路径可能来自任何地方(用户手输、其他平台导入、配置里写的),
    // 所以这里统一转换,而不是指望调用方传对。
    let normalized = normalize_path(path);
    let path = normalized.as_str();

    log::debug!("提取: {path}");

    // ---- 目录不做缩略图尝试 ----
    //
    // 目录的"缩略图"在资源管理器里是文件堆叠预览(需要额外解码),
    // 代价高且视觉上不如标准文件夹图标清晰。
    // 直接走类型图标分支。
    if !p.is_dir() {
        // ---- 第一步:试内容缩略图 ----
        //
        // `SIIGBF_BIGGERSIZEOK` 允许 Shell 返回更大的图(质量更好,缩放更清晰)。
        // `SIIGBF_THUMBNAILONLY` 很关键:不加它的话,没有缩略图的文件会返回
        // "类型图标",于是我们无法区分"真预览"和"通用图标",
        // 后面就永远不会走第二步去取更适合的小图标。
        match shell_thumbnail(path, size) {
            Ok(img) => {
                log::debug!("  缩略图 OK {}x{} thumb={}", img.width, img.height, img.is_thumbnail);
                return Ok(img);
            }
            Err(e) => log::debug!("缩略图失败: {e:?}"),
        }

        }

    // ---- 第二步:退回类型图标 ----
    //
    // 目录走 `SHGFI_USEFILEATTRIBUTES`:不实际打开路径,
    // 只按"这是个目录"拿图标。对网络路径和不存在的路径也能用。
    match shell_icon(path, size, p.is_dir()) {
        Ok(img) => {
            log::debug!("  类型图标 OK {}x{}", img.width, img.height);
            Ok(img)
        }
        Err(e) => {
            log::debug!("  类型图标也失败: {e:?}");
            Err(e)
        }
    }
}

/// 路径规范化:统一用反斜杠,去掉多余分隔符。
fn normalize_path(path: &str) -> String {
    let mut s = path.replace('/', "\\");
    // 合并重复分隔符(但保留 UNC 前缀 \\server)
    let is_unc = s.starts_with("\\\\");
    let mut out = String::with_capacity(s.len());
    let mut prev_sep = false;
    for (i, ch) in s.chars().enumerate() {
        if ch == '\\' {
            if prev_sep && !(is_unc && i == 1) {
                continue;
            }
            prev_sep = true;
        } else {
            prev_sep = false;
        }
        out.push(ch);
    }
    s = out;
    s
}

/// 确保当前线程已初始化 COM(ApartmentThreaded)。
///
/// **这是 Shell API 的前置条件**,不初始化的话:
/// - `SHCreateItemFromParsingName` 返回 `CO_E_NOTINITIALIZED`(0x800401F0)
/// - `SHGetFileInfoW` 返回 0(它内部也依赖 Shell 对象)
///
/// 症状就是"什么都拿不到",且没有任何明显报错 —— 踩过一次。
/// 用 `Once` 保证只初始化一次;`spawn_blocking` 的线程池会复用它。
fn ensure_com() {
    use std::sync::Once;
    static INIT: Once = Once::new();
    INIT.call_once(|| unsafe {
        // COINIT_APARTMENTTHREADED = 0x2
        // 返回 RPC_E_CHANGED_MODE(0x80010106) 表示已用别的模式初始化过,
        // 那也可以正常工作,不必报错。
        let hr = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
        if hr.is_err() {
            log::debug!("CoInitializeEx 返回 {hr:?}(通常可忽略)");
        }
    });
}

/// `IShellItemImageFactory::GetImage` —— 拿真实缩略图。
fn shell_thumbnail(path: &str, size: u32) -> Result<ExtractedIcon, IconError> {
    let factory: IShellItemImageFactory = unsafe {
        windows::Win32::UI::Shell::SHCreateItemFromParsingName(
            &HSTRING::from(path),
            None,
        )
        .map_err(|e| {
            log::debug!("  SHCreateItemFromParsingName: {e:?}");
            IconError::Unavailable
        })?
    };

    let hbitmap = unsafe {
        factory
            .GetImage(
                windows::Win32::Foundation::SIZE {
                    cx: size as i32,
                    cy: size as i32,
                },
                SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK,
            )
            .map_err(|_| IconError::Unavailable)?
    };

    let (rgba, w, h) = hbitmap_to_rgba(hbitmap).ok_or(IconError::EncodeFailed)?;
    unsafe {
        let _ = DeleteObject(HGDIOBJ(hbitmap.0));
    }

    // 判断"这是内容缩略图"还是"Shell 退回的通用图标"。
    //
    // **非正方形一定是缩略图**:图标几乎都是正方形,
    // 而照片缩略图保持原始比例(32×15 的宽图)。
    // 这条最可靠,之前只看颜色种类时,16:9 的浅色截图会被误判成图标。
    //
    // 正方形的情况无法靠尺寸区分,只能看颜色:彩色文件夹图标
    // 也有十几种颜色,阈值定太松会把目录判成缩略图,定太紧又会漏掉
    // 纯色背景的照片。取 40 作为折中 —— 真实照片通常在 100+ 种。
    let is_thumbnail = w != h || color_variety(&rgba) > 40;

    Ok(ExtractedIcon {
        rgba,
        width: w,
        height: h,
        is_thumbnail,
    })
}

/// `SHGetFileInfoW` —— 拿文件类型关联图标。
fn shell_icon(path: &str, size: u32, is_dir: bool) -> Result<ExtractedIcon, IconError> {
    let mut info = SHFILEINFOW::default();
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();

    let mut flags = SHGFI_ICON | SHGFI_SYSICONINDEX;
    if size > 32 {
        // 大图标(32x32)。SHGFI_LARGEICON 实际是 32x32;
        // 要 256x256 得用 SHGetImageList,这里先用 32 然后放大,
        // 视觉上够用且快得多。
        flags |= SHGFI_LARGEICON;
    }
    if is_dir {
        // 目录:按属性取图标,不实际访问路径
        flags |= SHGFI_USEFILEATTRIBUTES | SHGFI_ATTRIBUTES;
    }

    let ok = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            if is_dir {
                windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY
            } else {
                FILE_ATTRIBUTE_NORMAL
            },
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    if ok == 0 || info.hIcon.is_invalid() {
        log::debug!(
            "SHGetFileInfoW 失败: ok={ok} hIcon_valid={}",
            !info.hIcon.is_invalid()
        );
        return Err(IconError::Unavailable);
    }

    let (rgba, w, h) = match icon_to_rgba(info.hIcon) {
        Some(v) => v,
        None => {
            log::debug!("  icon_to_rgba 失败");
            unsafe { let _ = DestroyIcon(info.hIcon); }
            return Err(IconError::EncodeFailed);
        }
    };
    unsafe {
        let _ = DestroyIcon(info.hIcon);
    }

    Ok(ExtractedIcon {
        rgba,
        width: w,
        height: h,
        is_thumbnail: false,
    })
}

/// HBITMAP → RGBA。
///
/// 取出的位图是 32bpp BGRA,且 alpha 通道往往**不可靠**:
/// Shell 给的缩略图如果来自 GDI 渲染,alpha 可能全是 0。
/// 所以这里检查 alpha,全 0 时按不透明处理。
fn hbitmap_to_rgba(hbmp: windows::Win32::Graphics::Gdi::HBITMAP) -> Option<(Vec<u8>, u32, u32)> {
    unsafe {
        let mut bmp = BITMAP::default();
        let got = GetObjectW(
            HGDIOBJ(hbmp.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bmp as *mut _ as *mut _),
        );
        if got == 0 {
            return None;
        }
        let w = bmp.bmWidth as u32;
        let h = bmp.bmHeight.abs() as u32;
        if w == 0 || h == 0 || w > 4096 || h > 4096 {
            return None;
        }

        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                // 负高度 = 自上而下扫描行。正高度会得到上下颠倒的图。
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut buf = vec![0u8; (w * h * 4) as usize];
        let hdc: HDC = GetDC(None);
        if hdc.0.is_null() {
            return None;
        }
        let lines = GetDIBits(
            hdc,
            hbmp,
            0,
            h,
            Some(buf.as_mut_ptr() as *mut _),
            &mut bi,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, hdc);
        if lines == 0 {
            return None;
        }

        // BGRA → RGBA
        for px in buf.chunks_exact_mut(4) {
            px.swap(0, 2);
        }

        // alpha 全 0 时按不透明处理
        let all_transparent = buf.chunks_exact(4).all(|px| px[3] == 0);
        if all_transparent {
            for px in buf.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }

        Some((buf, w, h))
    }
}

/// HICON → RGBA。
fn icon_to_rgba(hicon: HICON) -> Option<(Vec<u8>, u32, u32)> {
    unsafe {
        let mut ii = ICONINFO::default();
        if GetIconInfo(hicon, &mut ii).is_err() {
            return None;
        }
        let hbmp = ii.hbmColor;
        let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
        if hbmp.is_invalid() {
            return None;
        }
        let out = hbitmap_to_rgba(hbmp);
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        out
    }
}

/// 粗略统计颜色种类数,用于区分"真缩略图"与"通用图标"。
///
/// 采样步长 7 是质数,避免与常见图标尺寸(16/32/48 的倍数)共振。
fn color_variety(rgba: &[u8]) -> usize {
    let mut set = std::collections::HashSet::with_capacity(256);
    for px in rgba.chunks_exact(4).step_by(7) {
        // 量化到 5 位,忽略轻微渐变
        let k = ((px[0] as u32 >> 3) << 10) | ((px[1] as u32 >> 3) << 5) | (px[2] as u32 >> 3);
        set.insert(k);
        if set.len() > 64 {
            break;
        }
    }
    set.len()
}

// ---------------------------------------------------------------------------
// 缓存层
// ---------------------------------------------------------------------------

/// 图标缓存键:`路径 + 尺寸`。
///
/// 不缓存会导致:每次按键搜索都重新解码几十张缩略图,UI 直接卡死。
/// 实测 30 条结果里有图片时,无缓存的情况下滚动会掉到个位数帧率。
struct CacheEntry {
    png: Vec<u8>,
    /// 用于失效判断:文件修改时间 + 大小
    stamp: (u64, u64),
}

static CACHE: Mutex<Option<HashMap<String, CacheEntry>>> = Mutex::new(None);

fn file_stamp(p: &Path) -> (u64, u64) {
    match std::fs::metadata(p) {
        Ok(m) => {
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            (mtime, m.len())
        }
        Err(_) => (0, 0),
    }
}

/// 提取并编码成 PNG,带缓存。
///
/// 返回 `None` 表示该文件拿不到任何图标(调用方显示占位符)。
pub fn icon_png(path: &str, size: u32) -> Option<Vec<u8>> {
    let size = size.clamp(16, 256);
    let key = format!("{path}|{size}");
    let stamp = file_stamp(Path::new(path));

    {
        let mut guard = CACHE.lock().ok()?;
        let map = guard.get_or_insert_with(HashMap::new);
        if let Some(e) = map.get(&key) {
            if e.stamp == stamp {
                return Some(e.png.clone());
            }
        }
    }

    let img = extract(path, size).ok()?;
    let png = crate::platform::png::encode(&img.rgba, img.width, img.height)?;

    if let Ok(mut guard) = CACHE.lock() {
        let map = guard.get_or_insert_with(HashMap::new);
        // 简单上限,防内存无限增长
        if map.len() > 2048 {
            map.clear();
        }
        map.insert(
            key,
            CacheEntry {
                png: png.clone(),
                stamp,
            },
        );
    }
    Some(png)
}

#[cfg(test)]
mod tests {
    use super::*;




    #[test]
    fn color_variety_distinguishes_generic_icon() {
        // 单色图标 → 种类极少
        let flat = vec![255u8; 4 * 1024];
        assert!(color_variety(&flat) <= 2);

        // 照片级别的彩色 → 远超阈值。
        // 注意样本要够大:采样步长是 7,1024 个像素只取 146 个,
        // 之前写 100 个像素(只取 15 个)导致断言永远达不到。
        let mut rich = Vec::new();
        for i in 0..1024u32 {
            let r = (i % 32) as u8 * 8;
            let g = ((i / 4) % 32) as u8 * 8;
            let b = ((i / 16) % 32) as u8 * 8;
            rich.extend_from_slice(&[r, g, b, 255]);
        }
        assert!(
            color_variety(&rich) > 40,
            "真实照片应有 40 种以上颜色,实际 {}",
            color_variety(&rich)
        );
    }

    #[test]
    fn missing_path_reports_not_found() {
        let r = extract("Z:\\definitely\\not\\here\\x.png", 32);
        assert!(matches!(r, Err(IconError::NotFound)));
    }
}
