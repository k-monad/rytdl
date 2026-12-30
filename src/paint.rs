//! GDI+ drawing in logical pixels, shared by the client area and owner-drawn controls.

use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::Graphics::{Gdi::HDC, GdiPlus as gp};

use crate::windows_text::wide;

const BASE: u32 = 0xfff6eee6;
const INK: u32 = 0xff0c151c;
const PREPEND: i32 = gp::MatrixOrderPrepend;

pub struct GdiPlus(usize);

pub fn init() -> io::Result<GdiPlus> {
    let mut token = 0;
    let config = gp::GdiplusStartupInput {
        GdiplusVersion: 1,
        SuppressExternalCodecs: 1,
        ..Default::default()
    };
    if unsafe { gp::GdiplusStartup(&mut token, &config, null_mut()) } != gp::Ok {
        return Err(io::Error::other("Windows could not start GDI+."));
    }
    Ok(GdiPlus(token))
}

impl Drop for GdiPlus {
    fn drop(&mut self) {
        unsafe { gp::GdiplusShutdown(self.0) }
    }
}

// Keep every successful allocation paired with its matching GDI+ destructor,
// including when painting has to stop partway through a frame.
type Release<T> = unsafe extern "system" fn(*mut T) -> gp::Status;
struct Owned<T>(*mut T, Release<T>);

fn make<T>(
    release: Release<T>,
    create: impl FnOnce(*mut *mut T) -> gp::Status,
) -> Option<Owned<T>> {
    let mut ptr = null_mut();
    if create(&mut ptr) == gp::Ok && !ptr.is_null() {
        Some(Owned(ptr, release))
    } else {
        None
    }
}

impl<T> Drop for Owned<T> {
    fn drop(&mut self) {
        unsafe { (self.1)(self.0) };
    }
}

fn path() -> Option<Owned<gp::GpPath>> {
    make(gp::GdipDeletePath, |out| unsafe {
        gp::GdipCreatePath(gp::FillModeAlternate, out)
    })
}

struct Canvas {
    graphics: Owned<gp::GpGraphics>,
    brush: Owned<gp::GpBrush>,
    pen: Owned<gp::GpPen>,
}

impl Canvas {
    fn new(dc: HDC, dpi: u32) -> Option<Self> {
        let scale = dpi as f32 / 96.;
        unsafe {
            let graphics = make(gp::GdipDeleteGraphics, |out| gp::GdipCreateFromHDC(dc, out))?;
            let brush = make(gp::GdipDeleteBrush, |out| {
                gp::GdipCreateSolidFill(BASE, out.cast())
            })?;
            let pen = make(gp::GdipDeletePen, |out| {
                gp::GdipCreatePen1(INK, 1., gp::UnitWorld, out)
            })?;
            gp::GdipSetPenStartCap(pen.0, gp::LineCapRound);
            gp::GdipSetPenEndCap(pen.0, gp::LineCapRound);
            gp::GdipSetPenLineJoin(pen.0, gp::LineJoinRound);
            gp::GdipSetPageUnit(graphics.0, gp::UnitPixel);
            gp::GdipSetSmoothingMode(graphics.0, gp::SmoothingModeAntiAlias);
            gp::GdipSetTextRenderingHint(graphics.0, gp::TextRenderingHintAntiAliasGridFit);
            gp::GdipScaleWorldTransform(graphics.0, scale, scale, PREPEND);
            gp::GdipGraphicsClear(graphics.0, BASE);
            Some(Self {
                graphics,
                brush,
                pen,
            })
        }
    }

    fn fill(&self, color: u32) -> *mut gp::GpBrush {
        unsafe { gp::GdipSetSolidFillColor(self.brush.0.cast(), color) };
        self.brush.0
    }

    fn stroke(&self, color: u32, width: f32) -> *mut gp::GpPen {
        unsafe {
            gp::GdipSetPenColor(self.pen.0, color);
            gp::GdipSetPenWidth(self.pen.0, width);
        }
        self.pen.0
    }

    fn line<const N: usize>(&self, color: u32, width: f32, pts: [(f32, f32); N]) {
        let p = pts.map(|(x, y)| gp::PointF { X: x, Y: y });
        unsafe {
            gp::GdipDrawLines(
                self.graphics.0,
                self.stroke(color, width),
                p.as_ptr(),
                N as i32,
            )
        };
    }

    fn rect(&self, bounds: [f32; 4], radius: f32, color: u32, border: Option<u32>) {
        let Some(path) = path() else { return };
        let [x, y, w, h] = bounds;
        let d = radius * 2.;
        let (r, b) = (x + w - d, y + h - d);
        unsafe {
            for (left, top, start) in [(x, y, 180.), (r, y, 270.), (r, b, 0.), (x, b, 90.)] {
                gp::GdipAddPathArc(path.0, left, top, d, d, start, 90.);
            }
            gp::GdipClosePathFigure(path.0);
            gp::GdipFillPath(self.graphics.0, self.fill(color), path.0);
            if let Some(edge) = border {
                gp::GdipDrawPath(self.graphics.0, self.stroke(edge, 1.), path.0);
            }
        }
    }

    fn text(
        &self,
        value: &str,
        [x, y, width]: [f32; 3],
        size: f32,
        semibold: bool,
        color: u32,
        align: gp::StringAlignment,
    ) -> f32 {
        let name = if semibold {
            "Segoe UI Semibold"
        } else {
            "Segoe UI"
        };
        let Some(family) = make(gp::GdipDeleteFontFamily, |out| unsafe {
            gp::GdipCreateFontFamilyFromName(wide(name).as_ptr(), null_mut(), out)
        })
        .or_else(|| {
            make(gp::GdipDeleteFontFamily, |out| unsafe {
                gp::GdipGetGenericFontFamilySansSerif(out)
            })
        }) else {
            return 0.;
        };
        let Some(font) = make(gp::GdipDeleteFont, |out| unsafe {
            gp::GdipCreateFont(family.0, size, gp::FontStyleRegular, gp::UnitPixel, out)
        }) else {
            return 0.;
        };
        let Some(fmt) = make(gp::GdipDeleteStringFormat, |out| unsafe {
            gp::GdipStringFormatGetGenericTypographic(out)
        }) else {
            return 0.;
        };
        let bounds = gp::RectF {
            X: x,
            Y: y,
            Width: width,
            Height: size * 1.7,
        };
        let mut measured = gp::RectF::default();
        let string = wide(value);
        unsafe {
            gp::GdipSetStringFormatFlags(
                fmt.0,
                gp::StringFormatFlagsNoFitBlackBox | gp::StringFormatFlagsNoWrap,
            );
            gp::GdipSetStringFormatTrimming(fmt.0, gp::StringTrimmingEllipsisCharacter);
            gp::GdipSetStringFormatAlign(fmt.0, align);
            gp::GdipDrawString(
                self.graphics.0,
                string.as_ptr(),
                -1,
                font.0,
                &bounds,
                fmt.0,
                self.fill(color),
            );
            gp::GdipMeasureString(
                self.graphics.0,
                string.as_ptr(),
                -1,
                font.0,
                &bounds,
                fmt.0,
                &mut measured,
                null_mut(),
                null_mut(),
            );
        }
        measured.Width.min(width)
    }

    fn logo(&self) {
        for y in [25., 33.] {
            let points = [
                (30., y),
                (39., y + 5.),
                (48., y),
                (48., y + 5.),
                (39., y + 10.),
                (30., y + 5.),
            ]
            .map(|(x, y)| gp::PointF { X: x, Y: y });
            unsafe {
                gp::GdipFillPolygon(
                    self.graphics.0,
                    self.fill(INK),
                    points.as_ptr(),
                    6,
                    gp::FillModeAlternate,
                )
            };
        }
    }

    fn link(&self) {
        let g = self.graphics.0;
        let p = self.stroke(0xff716c68, 1.55);
        unsafe {
            gp::GdipTranslateWorldTransform(g, 55., 212., PREPEND);
            gp::GdipRotateWorldTransform(g, -45., PREPEND);
            gp::GdipDrawArc(g, p, -11., -4., 8., 8., 90., 180.);
            gp::GdipDrawArc(g, p, 3., -4., 8., 8., -90., 180.);
            for dy in [-4., 4.] {
                gp::GdipDrawLine(g, p, -7., dy, -2., dy);
                gp::GdipDrawLine(g, p, 2., dy, 7., dy);
            }
            gp::GdipDrawLine(g, p, -5., 0., 5., 0.);
        }
    }

    fn selector(&self, folder: bool, label: &str, hot: bool, down: bool, focus: bool) {
        if hot || down || focus {
            let fill = if down { 0xffe4d9cf } else { 0xffeee5dc };
            self.rect([0.5, 1.5, 435., 48.], 9., fill, focus.then_some(0xff817872));
        }
        let (caption, y) = if folder {
            ("Save to", 14.)
        } else {
            ("Resolution", 15.)
        };
        self.text(
            caption,
            [2., y, 105.],
            15.,
            false,
            0xff6d6660,
            gp::StringAlignmentNear,
        );
        let width = self.text(
            label,
            [131., y, 278.],
            15.,
            true,
            0xff12181c,
            gp::StringAlignmentFar,
        );
        if folder {
            // Leave nine pixels between the icon and the measured, possibly elided label.
            let x = 409. - width - 25.;
            self.line(
                0xff11161a,
                1.35,
                [
                    (x, 31.),
                    (x, 19.),
                    (x + 6., 19.),
                    (x + 9., 22.),
                    (x + 16., 22.),
                    (x + 16., 31.),
                    (x, 31.),
                ],
            );
        }
        self.line(
            0xff11161a,
            1.45,
            [(421., y + 8.), (425., y + 12.), (429., y + 8.)],
        );
    }

    fn action(&self, label: &str, hot: bool, down: bool, focus: bool) {
        let fill = if down {
            0xff040a10
        } else if hot {
            0xff263039
        } else {
            INK
        };
        self.rect([0., 0., 436., 54.], 27., fill, None);
        if focus {
            self.rect([4., 4., 428., 46.], 23., fill, Some(0xffccc6c0));
        }
        let white = 0xfffefefe;
        let offset = match label {
            "Download" => {
                self.line(white, 1.65, [(172., 18.), (172., 30.)]);
                self.line(white, 1.65, [(167., 25.), (172., 30.), (177., 25.)]);
                self.line(
                    white,
                    1.65,
                    [(164., 30.), (164., 35.), (180., 35.), (180., 30.)],
                );
                20.
            }
            "Cancel" => {
                self.line(white, 1.65, [(178., 21.), (190., 33.)]);
                self.line(white, 1.65, [(190., 21.), (178., 33.)]);
                20.
            }
            _ => 0.,
        };
        self.text(
            label,
            [offset, 16., 436. - offset],
            16.,
            true,
            white,
            gp::StringAlignmentCenter,
        );
    }
}

pub fn background(dc: HDC, dpi: u32, focused: bool, progress: Option<u8>) {
    let Some(c) = Canvas::new(dc, dpi) else {
        return;
    };
    c.logo();
    c.text(
        super::TITLE,
        [56., 21., 210.],
        16.,
        true,
        INK,
        gp::StringAlignmentNear,
    );
    c.text(
        "Download video",
        [30., 81., 436.],
        34.,
        true,
        0xff10171c,
        gp::StringAlignmentNear,
    );
    c.rect(
        [30., 185., 436., 54.],
        14.,
        0xfffffaf5,
        Some(if focused { 0xff857c74 } else { 0xffd9d0c8 }),
    );
    c.line(0xffdcd2c9, 0.8, [(32., 298.), (464., 298.)]);
    if let Some(percent) = progress {
        c.line(0xffdcd2c9, 2., [(32., 355.), (464., 355.)]);
        if percent > 0 {
            let end = 32. + 432. * f32::from(percent.min(100)) / 100.;
            c.line(INK, 2., [(32., 355.), (end, 355.)]);
        }
    }
    c.link();
}

pub fn button(dc: HDC, dpi: u32, kind: u16, label: &str, hot: bool, down: bool, focus: bool) {
    let Some(c) = Canvas::new(dc, dpi) else {
        return;
    };
    match kind {
        101 | 106 => c.selector(kind == 101, label, hot, down, focus),
        102 => c.action(label, hot, down, focus),
        103 | 104 => {
            if hot || down || focus {
                let fill = if down { 0xffddd3c9 } else { 0xffe9dfd5 };
                c.rect([4., 4., 34., 34.], 10., fill, focus.then_some(0xff817872));
            }
            if kind == 104 {
                c.line(0xff393837, 1.3, [(15., 15.), (26., 26.)]);
                c.line(0xff393837, 1.3, [(26., 15.), (15., 26.)]);
            } else {
                c.line(0xff393837, 1.3, [(15., 21.), (27., 21.)]);
            }
        }
        _ => {}
    }
}
