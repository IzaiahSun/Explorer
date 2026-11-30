//! The app icon, drawn in code: a yellow Explorer-style folder with an address bar,
//! on a blue rounded square in the shape macOS uses for app icons.

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_app_kit::{
    NSBezierPath, NSBitmapImageFileType, NSBitmapImageRep, NSColor, NSGradient, NSGraphicsContext, NSImage, NSShadow,
};
use objc2_app_kit::NSAffineTransformNSAppKitAdditions;
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

fn rgb(r: u8, g: u8, b: u8, a: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0, a)
}

fn rrect(x: f64, y: f64, w: f64, h: f64, r: f64) -> Retained<NSBezierPath> {
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)), r, r)
}

/// Fills `path` with a vertical gradient from `bottom` to `top`.
fn fill_gradient(path: &NSBezierPath, bottom: &NSColor, top: &NSColor) {
    if let Some(gr) = NSGradient::initWithStartingColor_endingColor(NSGradient::alloc(), bottom, top) {
        gr.drawInBezierPath_angle(path, 90.0);
    }
}

fn shadow(blur: f64, dy: f64, alpha: f64) -> Retained<NSShadow> {
    let s = NSShadow::new();
    s.setShadowColor(Some(&rgb(0, 0, 0, alpha)));
    s.setShadowOffset(NSSize::new(0.0, dy));
    s.setShadowBlurRadius(blur);
    s
}

/// Draws the icon into the current graphics context, in a 1024 × 1024 space.
fn draw() {
    // Base: blue rounded square, lit from the top.
    let base = rrect(100.0, 100.0, 824.0, 824.0, 185.0);
    NSGraphicsContext::saveGraphicsState_class();
    shadow(28.0, -12.0, 0.35).set();
    rgb(31, 98, 214, 1.0).setFill();
    base.fill();
    NSGraphicsContext::restoreGraphicsState_class();
    fill_gradient(&base, &rgb(24, 86, 206, 1.0), &rgb(86, 170, 255, 1.0));
    let rim = rrect(102.0, 102.0, 820.0, 820.0, 183.0);
    rim.setLineWidth(4.0);
    rgb(255, 255, 255, 0.22).setStroke();
    rim.stroke();

    // Folder back with its tab.
    NSGraphicsContext::saveGraphicsState_class();
    shadow(30.0, -14.0, 0.30).set();
    let back = rrect(205.0, 250.0, 614.0, 440.0, 46.0);
    back.appendBezierPath(&rrect(205.0, 620.0, 270.0, 110.0, 40.0));
    rgb(226, 150, 20, 1.0).setFill();
    back.fill();
    NSGraphicsContext::restoreGraphicsState_class();
    fill_gradient(&back, &rgb(214, 138, 12, 1.0), &rgb(240, 172, 40, 1.0));

    // Papers peeking out.
    rgb(255, 255, 255, 0.78).setFill();
    rrect(250.0, 470.0, 520.0, 220.0, 22.0).fill();
    rgb(255, 255, 255, 0.97).setFill();
    rrect(235.0, 440.0, 554.0, 230.0, 22.0).fill();

    // Folder front.
    let front = rrect(185.0, 225.0, 654.0, 390.0, 46.0);
    NSGraphicsContext::saveGraphicsState_class();
    shadow(22.0, -6.0, 0.25).set();
    rgb(250, 190, 50, 1.0).setFill();
    front.fill();
    NSGraphicsContext::restoreGraphicsState_class();
    fill_gradient(&front, &rgb(247, 178, 36, 1.0), &rgb(255, 216, 96, 1.0));
    let lip = NSBezierPath::bezierPath();
    lip.moveToPoint(NSPoint::new(225.0, 612.0));
    lip.lineToPoint(NSPoint::new(799.0, 612.0));
    lip.setLineWidth(5.0);
    rgb(255, 240, 190, 0.9).setStroke();
    lip.stroke();

    // The address bar: path pieces with chevrons between them.
    let bar = rrect(245.0, 300.0, 534.0, 96.0, 48.0);
    NSGraphicsContext::saveGraphicsState_class();
    shadow(10.0, -3.0, 0.18).set();
    rgb(255, 255, 255, 0.96).setFill();
    bar.fill();
    NSGraphicsContext::restoreGraphicsState_class();
    let blue = rgb(40, 116, 236, 1.0);
    blue.setFill();
    rrect(290.0, 334.0, 92.0, 28.0, 14.0).fill();
    rgb(40, 116, 236, 0.75).setFill();
    rrect(446.0, 334.0, 110.0, 28.0, 14.0).fill();
    rgb(40, 116, 236, 0.5).setFill();
    rrect(620.0, 334.0, 110.0, 28.0, 14.0).fill();
    for x in [404.0, 578.0] {
        let ch = NSBezierPath::bezierPath();
        ch.moveToPoint(NSPoint::new(x, 368.0));
        ch.lineToPoint(NSPoint::new(x + 20.0, 348.0));
        ch.lineToPoint(NSPoint::new(x, 328.0));
        ch.setLineWidth(10.0);
        ch.setLineCapStyle(objc2_app_kit::NSLineCapStyle::Round);
        ch.setLineJoinStyle(objc2_app_kit::NSLineJoinStyle::Round);
        rgb(120, 130, 150, 1.0).setStroke();
        ch.stroke();
    }
}

/// The icon as PNG data, `px` pixels square.
pub fn png(px: usize) -> Vec<u8> {
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            px as isize,
            px as isize,
            8,
            4,
            true,
            false,
            &NSString::from_str("NSDeviceRGBColorSpace"),
            0,
            0,
        )
    };
    let Some(rep) = rep else { return vec![] };
    let Some(ctx) = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep) else { return vec![] };
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    let t = objc2_foundation::NSAffineTransform::transform();
    t.scaleBy(px as f64 / 1024.0);
    t.concat();
    draw();
    ctx.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();
    let data = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) };
    data.map(|d| d.to_vec()).unwrap_or_default()
}

/// The icon as an image for the Dock and the About panel.
pub fn image() -> Option<Retained<NSImage>> {
    let bytes = png(512);
    let data = objc2_foundation::NSData::with_bytes(&bytes);
    let img = NSImage::initWithData(NSImage::alloc(), &data)?;
    img.setSize(NSSize::new(512.0, 512.0));
    Some(img)
}

/// Writes an .iconset folder (the sizes macOS wants) for `iconutil`.
pub fn write_iconset(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for s in [16usize, 32, 128, 256, 512] {
        std::fs::write(dir.join(format!("icon_{s}x{s}.png")), png(s))?;
        std::fs::write(dir.join(format!("icon_{s}x{s}@2x.png")), png(s * 2))?;
    }
    Ok(())
}
