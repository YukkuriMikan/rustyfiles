//! rustyfiles fork: light automatic hinting for fonts that DirectWrite draws without hinting.
//!
//! DirectWrite grid-fits a TrueType font only through the font's own instructions, and a CFF
//! font only through the stem hints of each glyph: many CFF fonts carry none (Bricolage
//! Grotesque) or carry them on some glyphs only (Cal Sans UI: none on 'H' and 'E'), and round
//! overshoots are left below the baseline. At UI sizes the x-height, cap height and horizontal
//! stems of such fonts land on fractional pixels and differ from letter to letter ("z" looks
//! taller than "o"). For those fonts, every CFF font and every TrueType font without
//! instructions, the glyph is drawn here instead:
//! skrifa's automatic hinter in its light mode (FreeType's `FT_LOAD_TARGET_LIGHT`) moves points
//! only vertically, snapping blue zones (baseline, x-height, cap height) and horizontal stems to
//! the pixel grid, and keeps the horizontal shape and spacing, so layout and the horizontal
//! subpixel variants are unchanged. The hinted outline is filled by zeno into the same alpha
//! (grayscale) or RGB (ClearType) mask DirectWrite produces, with the same bounds and origin
//! conventions; the renderer's gamma and contrast correction apply to both alike.

use std::{
    collections::HashMap,
    ffi::c_void,
    sync::{Arc, LazyLock},
};

use anyhow::{Context, Result};
use gpui::{Bounds, DevicePixels, RenderGlyphParams, SUBPIXEL_VARIANTS_X, point, size};
use parking_lot::Mutex;
use skrifa::{
    DrawMemory, Font, GlyphId, HintEngine, HintOptions, MetadataProvider, PathSink, RasterTarget,
    ScalerFont, Tag, font::Variation,
};
use windows::Win32::Graphics::DirectWrite::*;
use windows::core::Interface;
use zeno::{Command, Mask, Vector};

/// Characters whose glyphs are looked at to tell whether a TrueType font carries instructions.
const PROBE_CHARS: [char; 8] = ['o', 'H', 'n', 'x', 'e', 'z', 'a', 'E'];

/// Sizes (pixels per em) kept per font; a UI uses a handful.
const MAX_SCALERS: usize = 32;

/// `GPUI_AUTOHINT=0` leaves every font to DirectWrite (read once), to compare the two.
pub(crate) static ENABLED: LazyLock<bool> =
    LazyLock::new(|| std::env::var("GPUI_AUTOHINT").map_or(true, |value| value.trim() != "0"));

/// A font face drawn with the automatic hinter.
pub(crate) struct AutohintFace {
    font: Font,
    /// Hinting setup per size (`f32::to_bits` of pixels per em). Setting up the hinter for a size
    /// is the costly part, drawing a glyph with it is cheap.
    scalers: Mutex<HashMap<u32, Arc<ScalerFont>>>,
}

impl std::fmt::Debug for AutohintFace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AutohintFace").finish_non_exhaustive()
    }
}

/// Why a face is drawn by DirectWrite rather than here, or that it is drawn here.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Hinting {
    /// TrueType outlines with their own instructions: DirectWrite runs them.
    Instructed,
    /// TrueType outlines without instructions, or CFF outlines: drawn here.
    Auto,
    /// Something this module does not draw (bitmaps, color fonts, simulated bold or oblique,
    /// fonts that need their instructions to draw correctly).
    Other,
}

impl AutohintFace {
    /// Returns the face to draw `face` with, or `None` when DirectWrite should keep drawing it.
    pub(crate) fn for_face(face: &IDWriteFontFace3) -> Option<Arc<Self>> {
        match Self::classify(face) {
            Ok((Hinting::Auto, Some(font))) => Some(Arc::new(Self {
                font,
                scalers: Mutex::new(HashMap::default()),
            })),
            Ok(_) => None,
            Err(error) => {
                log::debug!("autohint: face not classified, DirectWrite draws it: {error:#}");
                None
            }
        }
    }

    /// Tells how `face` is hinted and, for a face drawn here, loads it.
    pub(crate) fn classify(face: &IDWriteFontFace3) -> Result<(Hinting, Option<Font>)> {
        unsafe {
            if face.GetSimulations() != DWRITE_FONT_SIMULATIONS_NONE || face.IsColorFont().as_bool()
            {
                return Ok((Hinting::Other, None));
            }
            let is_cff = has_table(face, b"CFF ") || has_table(face, b"CFF2");
            let is_truetype = !is_cff && has_table(face, b"glyf");
            if !is_cff && !is_truetype {
                return Ok((Hinting::Other, None));
            }
            // A font program is only there for glyph instructions to call.
            if is_truetype && table_len(face, b"fpgm").unwrap_or(0) > 0 {
                return Ok((Hinting::Instructed, None));
            }
            let bytes = font_file_bytes(face)?;
            let index = face.GetIndex();
            if is_truetype {
                let font_ref = skrifa::FontRef::from_index(&bytes, index)?;
                let outlines = font_ref.outline_glyphs();
                if outlines.require_interpreter() {
                    return Ok((Hinting::Other, None));
                }
                if truetype_glyphs_have_instructions(&font_ref) {
                    return Ok((Hinting::Instructed, None));
                }
            }
            let font = Font::new(bytes, index).context("skrifa does not read the font")?;
            Ok((Hinting::Auto, Some(at_face_location(face, font)?)))
        }
    }

    fn scaler(&self, ppem: f32) -> Option<Arc<ScalerFont>> {
        let mut scalers = self.scalers.lock();
        if let Some(scaler) = scalers.get(&ppem.to_bits()) {
            return Some(scaler.clone());
        }
        let options = HintOptions::auto().with_target(RasterTarget::Light);
        let scaler = ScalerFont::hinted(self.font.clone(), ppem, options);
        if scaler.hint_engine() != Some(HintEngine::Auto) || scaler.hinting_error().is_some() {
            return None;
        }
        if scalers.len() >= MAX_SCALERS {
            scalers.clear();
        }
        let scaler = Arc::new(scaler);
        scalers.insert(ppem.to_bits(), scaler.clone());
        Some(scaler)
    }

    /// The hinted outline of a glyph in device pixels, y down, relative to the glyph's integer
    /// pen position (the subpixel variant already applied), as DirectWrite places it.
    fn outline(&self, params: &RenderGlyphParams) -> Option<Outline> {
        let ppem = params.font_size.as_f32() * params.scale_factor;
        if ppem.is_nan() || ppem <= 0.0 {
            return None;
        }
        let scaler = self.scaler(ppem)?;
        let glyph = scaler.outline(GlyphId::new(params.glyph_id.0))?;
        let mut outline = Outline {
            commands: Vec::new(),
            dx: params.subpixel_variant.x as f32 / SUBPIXEL_VARIANTS_X as f32,
            min: (f32::MAX, f32::MAX),
            max: (f32::MIN, f32::MIN),
        };
        glyph
            .draw(DrawMemory::Scratch, &mut outline)
            .inspect_err(|error| log::debug!("autohint: glyph {:?}: {error}", params.glyph_id))
            .ok()?;
        Some(outline)
    }

    /// Pixel bounds of the glyph's mask, or `None` to let DirectWrite draw it.
    pub(crate) fn raster_bounds(&self, params: &RenderGlyphParams) -> Option<Bounds<DevicePixels>> {
        let outline = self.outline(params)?;
        Some(outline.pixel_bounds(params.subpixel_rendering))
    }

    /// The glyph's mask over `bounds`: one byte of coverage per pixel, or for ClearType four
    /// bytes (red, green, blue coverage and a zero) per pixel, as DirectWrite's path returns.
    pub(crate) fn rasterize(
        &self,
        params: &RenderGlyphParams,
        bounds: Bounds<DevicePixels>,
    ) -> Option<Vec<u8>> {
        let outline = self.outline(params)?;
        Some(outline.rasterize(bounds, params.subpixel_rendering))
    }
}

/// A hinted glyph outline in device pixels, y down.
struct Outline {
    commands: Vec<Command>,
    /// Horizontal subpixel offset added to every point.
    dx: f32,
    min: (f32, f32),
    max: (f32, f32),
}

impl Outline {
    fn add(&mut self, x: f32, y: f32) -> zeno::Point {
        let (x, y) = (x + self.dx, -y);
        self.min = (self.min.0.min(x), self.min.1.min(y));
        self.max = (self.max.0.max(x), self.max.1.max(y));
        zeno::Point::new(x, y)
    }

    fn pixel_bounds(&self, subpixel_rendering: bool) -> Bounds<DevicePixels> {
        if self.commands.is_empty() || self.min.0 > self.max.0 || self.min.1 > self.max.1 {
            return Bounds::default();
        }
        // ClearType samples each channel a third of a pixel to either side.
        let spread = if subpixel_rendering { 1.0 / 3.0 } else { 0.0 };
        let left = (self.min.0 - spread).floor() as i32;
        let right = (self.max.0 + spread).ceil() as i32;
        let top = self.min.1.floor() as i32;
        let bottom = self.max.1.ceil() as i32;
        if right <= left || bottom <= top {
            return Bounds::default();
        }
        Bounds {
            origin: point(DevicePixels(left), DevicePixels(top)),
            size: size(DevicePixels(right - left), DevicePixels(bottom - top)),
        }
    }

    fn rasterize(&self, bounds: Bounds<DevicePixels>, subpixel_rendering: bool) -> Vec<u8> {
        let width = bounds.size.width.0.max(0) as usize;
        let height = bounds.size.height.0.max(0) as usize;
        let origin = Vector::new(-bounds.origin.x.0 as f32, -bounds.origin.y.0 as f32);
        let coverage = |shift: f32| {
            let mut mask = vec![0u8; width * height];
            Mask::new(self.commands.as_slice())
                .size(width as u32, height as u32)
                .offset(Vector::new(origin.x + shift, origin.y))
                .render_into(&mut mask, None);
            mask
        };
        if !subpixel_rendering {
            return coverage(0.0);
        }
        // Each channel is the coverage of a one pixel wide window centred on its subpixel
        // (red on the left third): a box filter three subpixels wide, as light as FreeType's
        // LCD filter, so stems keep colour fringes no stronger than DirectWrite's ClearType.
        let red = coverage(1.0 / 3.0);
        let green = coverage(0.0);
        let blue = coverage(-1.0 / 3.0);
        let mut rgba = vec![0u8; width * height * 4];
        for (ix, pixel) in rgba.chunks_exact_mut(4).enumerate() {
            pixel[0] = red[ix];
            pixel[1] = green[ix];
            pixel[2] = blue[ix];
        }
        rgba
    }
}

impl PathSink for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.add(x, y);
        self.commands.push(Command::MoveTo(p));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.add(x, y);
        self.commands.push(Command::LineTo(p));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let c = self.add(cx0, cy0);
        let p = self.add(x, y);
        self.commands.push(Command::QuadTo(c, p));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let c0 = self.add(cx0, cy0);
        let c1 = self.add(cx1, cy1);
        let p = self.add(x, y);
        self.commands.push(Command::CurveTo(c0, c1, p));
    }

    fn close(&mut self) {
        self.commands.push(Command::Close);
    }
}

fn tag(bytes: &[u8; 4]) -> u32 {
    // DirectWrite's table tags are the four characters in memory order.
    u32::from_le_bytes(*bytes)
}

/// Returns the length of the table, `None` when the face does not have it.
unsafe fn table_len(face: &IDWriteFontFace3, name: &[u8; 4]) -> Option<u32> {
    let mut data = std::ptr::null_mut();
    let mut len = 0u32;
    let mut context = std::ptr::null_mut();
    let mut exists = windows::core::BOOL(0);
    unsafe { face.TryGetFontTable(tag(name), &mut data, &mut len, &mut context, &mut exists) }
        .ok()?;
    if !exists.as_bool() {
        return None;
    }
    unsafe { face.ReleaseFontTable(context) };
    Some(len)
}

unsafe fn has_table(face: &IDWriteFontFace3, name: &[u8; 4]) -> bool {
    unsafe { table_len(face, name) }.is_some()
}

/// Returns `font` at the variation location DirectWrite selected for `face`.
unsafe fn at_face_location(face: &IDWriteFontFace3, font: Font) -> Result<Font> {
    let Ok(face5) = face.cast::<IDWriteFontFace5>() else {
        return Ok(font);
    };
    if !unsafe { face5.HasVariations() }.as_bool() {
        return Ok(font);
    }
    let count = unsafe { face5.GetFontAxisValueCount() } as usize;
    let mut values = vec![DWRITE_FONT_AXIS_VALUE::default(); count];
    unsafe { face5.GetFontAxisValues(&mut values)? };
    let variations = values
        .iter()
        .map(|value| {
            Variation::new(
                Tag::from_be_bytes(value.axisTag.0.to_le_bytes()),
                value.value,
            )
        })
        .collect::<Vec<_>>();
    Ok(font.instance_builder().variations(variations).build())
}

/// Copies the whole file the face comes from (a font file on disk or one added from memory).
unsafe fn font_file_bytes(face: &IDWriteFontFace3) -> Result<Vec<u8>> {
    unsafe {
        let mut count = 0u32;
        face.GetFiles(&mut count, None)?;
        anyhow::ensure!(count == 1, "the face comes from {count} files");
        let mut files = [None];
        face.GetFiles(&mut count, Some(files.as_mut_ptr()))?;
        let file: IDWriteFontFile = files[0].take().context("no font file")?;
        let mut key: *mut c_void = std::ptr::null_mut();
        let mut key_size = 0u32;
        file.GetReferenceKey(&mut key, &mut key_size)?;
        let loader = file.GetLoader()?;
        let stream = loader.CreateStreamFromKey(key, key_size)?;
        let len = stream.GetFileSize()?;
        let mut fragment: *mut c_void = std::ptr::null_mut();
        let mut context: *mut c_void = std::ptr::null_mut();
        stream.ReadFileFragment(&mut fragment, 0, len, &mut context)?;
        let bytes = std::slice::from_raw_parts(fragment as *const u8, len as usize).to_vec();
        stream.ReleaseFileFragment(context);
        Ok(bytes)
    }
}

/// True when any of a few common letters carries TrueType instructions.
fn truetype_glyphs_have_instructions(font_ref: &skrifa::FontRef) -> bool {
    let charmap = font_ref.charmap();
    let outlines = font_ref.outline_glyphs();
    PROBE_CHARS.iter().any(|&ch| {
        charmap
            .map(ch)
            .and_then(|glyph| outlines.get(glyph))
            .and_then(|outline| outline.has_hinting())
            .unwrap_or(false)
    })
}
