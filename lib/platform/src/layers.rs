//! Core Animation helpers of the Apple hosts' web views (macOS, iOS):
//! corner masks as `CGPath`s, hole masks as alpha images, the layer transform
//! mapping a page's box where the document draws it, and a snapshot's pixel
//! copy.

use std::cell::RefCell;

use objc2::{rc::Retained, runtime::AnyObject};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
	CGBitmapContextCreate, CGBitmapContextCreateImage, CGBlendMode, CGColorSpace, CGContext,
	CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, CGInterpolationQuality, CGMutablePath, CGPath,
	kCGColorSpaceSRGB,
};
use objc2_quartz_core::{
	CACornerMask, CALayer, CAShapeLayer, CATransform3D, kCAFilterLinear, kCAFilterTrilinear,
	kCAGravityResize,
};
use stencil_math::{DCorners, DMat4};

use crate::{DRect, WebViewHole, WebViewSnapshot};

/// Masks `layer` with `path` through the shape layer kept in `slot`
/// (created on first use), or removes the mask (`None`).
pub fn set_mask(
	layer: &CALayer,
	slot: &RefCell<Option<Retained<CAShapeLayer>>>,
	path: Option<&CGPath>,
) {
	let mut slot = slot.borrow_mut();
	let Some(path) = path else {
		if slot.take().is_some() {
			// SAFETY: clearing the mask.
			unsafe { layer.setMask(None) };
		}
		return;
	};
	let mask = slot.get_or_insert_with(|| {
		let mask = CAShapeLayer::new();
		// SAFETY: the mask is a standalone layer owned by the entry and set
		// on this layer only.
		unsafe { layer.setMask(Some(&mask)) };
		mask
	});
	mask.setFrame(layer.bounds());
	mask.setPath(Some(path));
}

/// Draws the page under `layer` (a web view's own layer) at `raster`
/// texels per point: rasterized as one surface, mipmapped (trilinear), or
/// live again at full size (`None`).
///
/// Tilted, `WebKit`'s tiles would each meet the scale and the transform on
/// their own: their clipped, antialiased edges leave lines along the tile
/// grid, and a page at a third of its size drops most of its text's
/// pixels. As one surface the tiles are drawn flat, abutting, then the
/// surface is scaled once, trilinear. Only `layer`'s own filter changes:
/// mipmapping `WebKit`'s tiles makes Core Animation cache their `IOSurfaces`,
/// which `WebKit` repaints in place, so a page shown after a dock kept
/// showing a stale buffer (macOS and iOS, verified live).
pub fn set_raster(layer: &CALayer, raster: Option<f64>) {
	if layer.shouldRasterize() != raster.is_some() {
		layer.setShouldRasterize(raster.is_some());
	}
	if let Some(scale) = raster
		&& layer.rasterizationScale() != scale
	{
		layer.setRasterizationScale(scale);
	}
	// SAFETY: immutable Core Animation constants.
	let filter = unsafe {
		if raster.is_some() {
			kCAFilterTrilinear
		} else {
			kCAFilterLinear
		}
	};
	if &*layer.minificationFilter() != filter {
		layer.setMinificationFilter(filter);
	}
}

/// The layer transform putting a page's box where `matrix` (column-major,
/// box → view points) maps it, in a container at `shown`: Core Animation's
/// row-vector matrices take the columns in order.
pub fn layer_transform(matrix: &DMat4, shown: DRect) -> CATransform3D {
	let m = matrix.to_cols_array();
	let t = CATransform3D {
		m11: m[0],
		m12: m[1],
		m13: m[2],
		m14: m[3],
		m21: m[4],
		m22: m[5],
		m23: m[6],
		m24: m[7],
		m31: m[8],
		m32: m[9],
		m33: m[10],
		m34: m[11],
		m41: m[12],
		m42: m[13],
		m43: m[14],
		m44: m[15],
	};
	t.concat(CATransform3D::new_translation(-shown.x, -shown.y, 0.0))
}

/// `(radius, corners)` when every rounded corner of `radius` (top-left,
/// top-right, bottom-right, bottom-left) has the same radius: the layer's
/// `cornerRadius` and `maskedCorners` (in the flipped layer, `MinY` is the
/// top).
pub fn even_corners(radius: DCorners) -> Option<(f64, usize)> {
	let bits = [
		CACornerMask::LayerMinXMinYCorner,
		CACornerMask::LayerMaxXMinYCorner,
		CACornerMask::LayerMaxXMaxYCorner,
		CACornerMask::LayerMinXMaxYCorner,
	];
	let corners_of = radius.to_array();
	let max = corners_of.into_iter().fold(0.0, f64::max);
	let mut corners = 0;
	for (r, bit) in corners_of.into_iter().zip(bits) {
		if r > 0.0 {
			if (r - max).abs() > 0.25 {
				return None;
			}
			corners |= bit.0;
		}
	}
	Some((max, corners))
}

/// A path of `rect` with corner radii `radius` (top-left, top-right,
/// bottom-right, bottom-left), in the flipped layer's coordinates.
pub fn rounded(rect: DRect, radius: DCorners) -> CFRetained<CGMutablePath> {
	let path = CGMutablePath::new();
	add_rounded(&path, rect, radius);
	path
}

/// A container's hole mask: its layer, the geometry it was rendered from and
/// the scale it was rendered at.
pub struct HoleMask {
	layer: Retained<CALayer>,
	shown: DRect,
	holes: Vec<WebViewHole>,
	size:  (f64, f64),
	scale: f64,
}

/// Masks `layer` at `shown` (view points) so `holes` (view points;
/// overlapping ones stay cut) show what is under it, or removes the mask
/// without holes. The mask is an alpha image because Core Graphics' path
/// subtraction is iOS 16+/macOS 13+ and a direct reference would make dyld
/// reject the app on iOS 15.
pub fn set_hole_mask(
	layer: &CALayer,
	slot: &RefCell<Option<HoleMask>>,
	shown: DRect,
	holes: &[WebViewHole],
) {
	if holes.is_empty() {
		if slot.borrow_mut().take().is_some() {
			// SAFETY: clearing the mask.
			unsafe { layer.setMask(None) };
		}
		return;
	}
	let bounds = layer.bounds();
	let size = (bounds.size.width, bounds.size.height);
	let scale = {
		let scale = layer.contentsScale();
		if scale.is_finite() && scale > 0.0 { scale } else { 1.0 }
	};
	let stale = {
		let slot = slot.borrow();
		match slot.as_ref() {
			Some(mask) => {
				mask.shown != shown
					|| mask.size != size
					|| mask.scale != scale
					|| mask.holes.as_slice() != holes
			},
			None => true,
		}
	};
	if !stale {
		if let Some(mask) = slot.borrow().as_ref() {
			mask.layer.setFrame(bounds);
		}
		return;
	}
	let width = (size.0 * scale).ceil().max(1.0);
	let height = (size.1 * scale).ceil().max(1.0);
	let (Ok(width), Ok(height)) = (usize::try_from(width as u64), usize::try_from(height as u64))
	else {
		tracing::warn!(?size, scale, "hole mask is too large to render");
		return;
	};
	let Some(image) = hole_image(shown, holes, width, height, scale) else {
		tracing::warn!(width, height, scale, "cannot render the hole mask");
		return;
	};
	let mut slot = slot.borrow_mut();
	let mask = slot.get_or_insert_with(|| {
		let mask = CALayer::new();
		// A frame fills the container's bounds, whatever its pixel size.
		// SAFETY: an immutable Core Animation constant.
		mask.setContentsGravity(unsafe { kCAGravityResize });
		// SAFETY: the mask is a standalone layer owned by the entry and set
		// on this layer only.
		unsafe { layer.setMask(Some(&mask)) };
		HoleMask {
			layer: mask,
			shown,
			holes: Vec::with_capacity(holes.len()),
			size:  (0.0, 0.0),
			scale: 0.0,
		}
	});
	mask.layer.setFrame(bounds);
	mask.layer.setContentsScale(scale);
	let contents: &AnyObject = image.as_ref();
	// SAFETY: a layer takes a `CGImage` as its contents.
	unsafe { mask.layer.setContents(Some(contents)) };
	mask.shown = shown;
	mask.holes.clear();
	mask.holes.extend_from_slice(holes);
	mask.size = size;
	mask.scale = scale;
}

/// Renders `shown` opaque white with `holes` cleared, in top-left point
/// coordinates, as an sRGB premultiplied-alpha image.
fn hole_image(
	shown: DRect,
	holes: &[WebViewHole],
	width: usize,
	height: usize,
	scale: f64,
) -> Option<CFRetained<CGImage>> {
	let row = width.checked_mul(4)?;
	let mut rgba = vec![0_u8; row.checked_mul(height)?];
	// SAFETY: immutable CoreGraphics color-space name constant.
	let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
	let info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
	// SAFETY: `rgba` holds `height` rows of `row` bytes and outlives the
	// context; `CGBitmapContextCreateImage` copies it before `rgba` is
	// dropped.
	let context = unsafe {
		CGBitmapContextCreate(rgba.as_mut_ptr().cast(), width, height, 8, row, Some(&space), info)
	}?;
	// Top-left points to Core Graphics' bottom-left bitmap user space.
	#[expect(clippy::cast_precision_loss, reason = "mask sides are far below 2^52")]
	let pixels_high = height as f64;
	CGContext::translate_ctm(Some(&context), 0.0, pixels_high);
	CGContext::scale_ctm(Some(&context), scale, -scale);
	CGContext::set_should_antialias(Some(&context), true);
	let local = |r: DRect| r - shown.origin();
	CGContext::set_blend_mode(Some(&context), CGBlendMode::Normal);
	CGContext::set_rgb_fill_color(Some(&context), 1.0, 1.0, 1.0, 1.0);
	let base = local(shown);
	// Fill to the bitmap's far edge so the fractional pixel of `ceil` stays
	// opaque rather than leaving a translucent rim after `contentsGravity`
	// stretches the image back to the layer bounds.
	let base_w = base.w.ceil();
	let base_h = base.h.ceil();
	CGContext::fill_rect(
		Some(&context),
		CGRect::new(
			CGPoint::new(base.x, base.y),
			CGSize::new(base_w.max(0.0), base_h.max(0.0)),
		),
	);
	CGContext::set_blend_mode(Some(&context), CGBlendMode::Clear);
	for hole in holes {
		let path = rounded(local(hole.rect.as_drect()), hole.radius);
		let path: &CGPath = &**path;
		CGContext::add_path(Some(&context), Some(path));
		CGContext::fill_path(Some(&context));
	}
	let image = CGBitmapContextCreateImage(Some(&context));
	drop(context);
	image
}

/// Whether `point` (the masked layer's coordinates) is outside the mask
/// [`set_hole_mask`] left in `slot`, in a hole or past the container: input
/// there is the app's, whose view shows there. `false` without holes.
pub fn in_hole(slot: &RefCell<Option<HoleMask>>, point: CGPoint) -> bool {
	let slot = slot.borrow();
	let Some(mask) = slot.as_ref() else {
		return false;
	};
	let shown = mask.shown;
	if point.x < 0.0 || point.y < 0.0 || point.x >= shown.w || point.y >= shown.h {
		return true;
	}
	mask.holes.iter().any(|hole| {
		let rect = hole.rect.as_drect() - shown.origin();
		in_rounded(rect, hole.radius, point.x, point.y)
	})
}

/// Whether `(x, y)` is in `rect` with corner radii `radius` (clamped to fit).
fn in_rounded(rect: DRect, radius: DCorners, x: f64, y: f64) -> bool {
	let (x0, y0) = (rect.x, rect.y);
	let (x1, y1) = (rect.x + rect.w.max(0.0), rect.y + rect.h.max(0.0));
	if x < x0 || x > x1 || y < y0 || y > y1 || x1 <= x0 || y1 <= y0 {
		return false;
	}
	let fit = (x1 - x0).min(y1 - y0) / 2.0;
	let DCorners { top_left: tl, top_right: tr, bottom_right: br, bottom_left: bl } = radius;
	let (tl, tr, br, bl) =
		(tl.clamp(0.0, fit), tr.clamp(0.0, fit), br.clamp(0.0, fit), bl.clamp(0.0, fit));
	let corner = |cx: f64, cy: f64, r: f64| {
		let (dx, dy) = (x - cx, y - cy);
		dx * dx + dy * dy <= r * r
	};
	if x < x0 + tl && y < y0 + tl {
		return corner(x0 + tl, y0 + tl, tl);
	}
	if x > x1 - tr && y < y0 + tr {
		return corner(x1 - tr, y0 + tr, tr);
	}
	if x > x1 - br && y > y1 - br {
		return corner(x1 - br, y1 - br, br);
	}
	if x < x0 + bl && y > y1 - bl {
		return corner(x0 + bl, y1 - bl, bl);
	}
	true
}

/// Adds `rect` with corner radii `radius` (clamped to fit) to `path`.
pub fn add_rounded(path: &CGMutablePath, rect: DRect, radius: DCorners) {
	let (x0, y0) = (rect.x, rect.y);
	let (x1, y1) = (rect.x + rect.w.max(0.0), rect.y + rect.h.max(0.0));
	let fit = (x1 - x0).min(y1 - y0) / 2.0;
	let DCorners { top_left: tl, top_right: tr, bottom_right: br, bottom_left: bl } = radius;
	let (tl, tr, br, bl) =
		(tl.clamp(0.0, fit), tr.clamp(0.0, fit), br.clamp(0.0, fit), bl.clamp(0.0, fit));
	let path = Some(path);
	let none = std::ptr::null();
	// SAFETY: plain path construction with no transform.
	unsafe {
		CGMutablePath::move_to_point(path, none, x0 + tl, y0);
		CGMutablePath::add_arc_to_point(path, none, x1, y0, x1, y0 + tr, tr);
		CGMutablePath::add_arc_to_point(path, none, x1, y1, x1 - br, y1, br);
		CGMutablePath::add_arc_to_point(path, none, x0, y1, x0, y1 - bl, bl);
		CGMutablePath::add_arc_to_point(path, none, x0, y0, x0 + tl, y0, tl);
	}
	CGMutablePath::close_subpath(path);
}

/// The overlap of `a` and `b` (empty at `a`'s origin when they miss).
pub fn intersect(a: DRect, b: DRect) -> DRect {
	a.intersect(&b)
}

/// `image`'s pixels as sRGB RGBA with premultiplied alpha (a worker
/// thread's copy).
pub fn pixels(image: &CGImage) -> Option<WebViewSnapshot> {
	let width = CGImage::width(Some(image));
	let height = CGImage::height(Some(image));
	let row = width.checked_mul(4)?;
	if width == 0 || height == 0 {
		return None;
	}
	let mut rgba = vec![0_u8; row.checked_mul(height)?];
	// SAFETY: immutable CoreGraphics color-space name constant.
	let Some(space) = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })) else {
		tracing::warn!("cannot make the sRGB color space for a snapshot");
		return None;
	};
	let info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
	// SAFETY: `rgba` holds `height` rows of `row` bytes and outlives the
	// context, which is dropped before `rgba` is read.
	let context = unsafe {
		CGBitmapContextCreate(rgba.as_mut_ptr().cast(), width, height, 8, row, Some(&space), info)
	};
	let Some(context) = context else {
		tracing::warn!(width, height, "cannot make a bitmap context for a snapshot");
		return None;
	};
	CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::None);
	#[expect(clippy::cast_precision_loss, reason = "image sides are far below 2^52")]
	let bounds = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width as f64, height as f64));
	CGContext::draw_image(Some(&context), bounds, Some(image));
	drop(context);
	Some(WebViewSnapshot {
		width: u32::try_from(width).ok()?,
		height: u32::try_from(height).ok()?,
		rgba,
	})
}
