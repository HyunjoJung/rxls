//! Bounded deterministic per-page PNG rasterization.

use tiny_skia::{
    FillRule, FilterQuality, IntSize, Mask, Paint, Path, PathBuilder, Pixmap, PixmapPaint,
    Rect as SkRect, Stroke, Transform,
};

use crate::error::{LimitKind, RenderError};
use crate::print::{PrintDocument, PrintPage};
use crate::scene::{
    backend_image_trace, BackendGeometryTrace, BackendGlyphTraceBuilder, BackendNodeTrace,
    BackendPathTraceBuilder, Fixed, ImageNode, PathCommand, PathNode, Rect, Rgb, SceneNode,
    FIXED_UNITS_PER_PIXEL,
};

const MAX_CLIP_GROUP_DEPTH: usize = 64;

/// Rasterize one print page at an explicit integer DPI.
///
/// The page is preflighted before pixel allocation and encoded independently,
/// so callers never need to retain a document-sized raster surface. Text must
/// already be a shaped glyph-outline node; pass a verified font pack while
/// building the print document.
pub fn render_print_page_png(
    page: &PrintPage,
    dpi: u32,
    document: &PrintDocument,
) -> Result<Vec<u8>, RenderError> {
    render_print_page_png_impl(page, dpi, document, None)
}

#[cfg(test)]
pub(crate) fn render_print_page_png_with_trace(
    page: &PrintPage,
    dpi: u32,
    document: &PrintDocument,
) -> Result<(Vec<u8>, BackendGeometryTrace), RenderError> {
    let mut trace = BackendGeometryTrace::new(&page.scene);
    let png = render_print_page_png_impl(page, dpi, document, Some(&mut trace))?;
    Ok((png, trace))
}

fn render_print_page_png_impl(
    page: &PrintPage,
    dpi: u32,
    document: &PrintDocument,
    trace: Option<&mut BackendGeometryTrace>,
) -> Result<Vec<u8>, RenderError> {
    if !(36..=1_200).contains(&dpi) {
        return Err(RenderError::Backend {
            reason: "png_dpi_out_of_range",
        });
    }
    let width = raster_dimension(page.scene.width, dpi)?;
    let height = raster_dimension(page.scene.height, dpi)?;
    enforce(
        LimitKind::RasterDimension,
        u64::from(document.limits.max_raster_dimension),
        u64::from(width.max(height)),
    )?;
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or(RenderError::CoordinateOverflow)?;
    enforce(
        LimitKind::RasterPixels,
        document.limits.max_raster_pixels,
        pixels,
    )?;
    let commands = page.scene.nodes.iter().try_fold(0_u64, |sum, node| {
        sum.checked_add(node_command_count(node, 0)?)
            .ok_or(RenderError::CoordinateOverflow)
    })?;
    enforce(
        LimitKind::BackendCommands,
        document.limits.max_backend_commands,
        commands,
    )?;

    let mut pixmap = Pixmap::new(width, height).ok_or(RenderError::Backend {
        reason: "png_surface_allocation",
    })?;
    pixmap.fill(color(page.scene.background));
    let scale = dpi as f32 / 96.0;
    let base_transform = Transform::from_scale(scale, scale);
    let mut scratch_mask = ScratchClipMask::new(width, height);
    draw_scene_nodes(
        &mut pixmap,
        &page.scene.nodes,
        dpi,
        scale,
        base_transform,
        None,
        &mut scratch_mask,
        trace,
        0,
    )?;
    let png = encode_pixmap_png(pixmap)?;
    enforce(
        LimitKind::PngBytes,
        document.limits.max_png_bytes_per_page,
        png.len() as u64,
    )?;
    Ok(png)
}

fn encode_pixmap_png(pixmap: Pixmap) -> Result<Vec<u8>, RenderError> {
    let width = pixmap.width();
    let height = pixmap.height();
    let mut rgba = pixmap.take();
    for pixel in rgba.chunks_exact_mut(4) {
        let alpha = pixel[3];
        if alpha != 255 && alpha != 0 {
            if let Some(color) =
                tiny_skia::PremultipliedColorU8::from_rgba(pixel[0], pixel[1], pixel[2], alpha)
            {
                let demultiplied = color.demultiply();
                pixel[0] = demultiplied.red();
                pixel[1] = demultiplied.green();
                pixel[2] = demultiplied.blue();
                pixel[3] = demultiplied.alpha();
            }
        }
    }
    let mut encoded = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut encoded, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|_| RenderError::Backend {
            reason: "png_encoding",
        })?;
        writer
            .write_image_data(&rgba)
            .map_err(|_| RenderError::Backend {
                reason: "png_encoding",
            })?;
    }
    Ok(encoded)
}

fn node_command_count(node: &SceneNode, depth: usize) -> Result<u64, RenderError> {
    match node {
        SceneNode::ClipGroup(group) => {
            if depth >= MAX_CLIP_GROUP_DEPTH {
                return Err(RenderError::Backend {
                    reason: "png_clip_group_depth",
                });
            }
            group.nodes.iter().try_fold(2_u64, |sum, node| {
                sum.checked_add(node_command_count(node, depth + 1)?)
                    .ok_or(RenderError::CoordinateOverflow)
            })
        }
        SceneNode::Rect(_) => Ok(1),
        SceneNode::Line(_) => Ok(2),
        SceneNode::Path(node) => Ok(node.commands.len() as u64),
        SceneNode::Image(_) => Ok(1),
        SceneNode::Text(_) => Err(RenderError::Backend {
            reason: "png_requires_outlined_text",
        }),
        SceneNode::GlyphRun(node) => {
            if !node.metadata_is_valid() {
                return Err(RenderError::Backend {
                    reason: "invalid_glyph_metadata",
                });
            }
            (node.commands.len() as u64)
                .checked_add(node.decorations.len() as u64 * 2)
                .ok_or(RenderError::CoordinateOverflow)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_scene_nodes(
    pixmap: &mut Pixmap,
    nodes: &[SceneNode],
    dpi: u32,
    scale: f32,
    base_transform: Transform,
    active_clip: Option<Rect>,
    scratch_mask: &mut ScratchClipMask,
    mut trace: Option<&mut BackendGeometryTrace>,
    depth: usize,
) -> Result<(), RenderError> {
    for node in nodes {
        match node {
            SceneNode::ClipGroup(group) => {
                if depth >= MAX_CLIP_GROUP_DEPTH {
                    return Err(RenderError::Backend {
                        reason: "png_clip_group_depth",
                    });
                }
                let nested_clip = match active_clip {
                    Some(active_clip) => intersect_rects(active_clip, group.clip)?,
                    None => normalize_clip(group.clip),
                };
                if let Some(trace) = trace.as_deref_mut() {
                    trace.push(BackendNodeTrace::ClipStart(group.clip));
                }
                draw_scene_nodes(
                    pixmap,
                    &group.nodes,
                    dpi,
                    scale,
                    base_transform,
                    Some(nested_clip),
                    scratch_mask,
                    trace.as_deref_mut(),
                    depth + 1,
                )?;
                if let Some(trace) = trace.as_deref_mut() {
                    trace.push(BackendNodeTrace::ClipEnd);
                }
            }
            SceneNode::Rect(node) => {
                let Some(rect) = sk_rect(node.rect) else {
                    continue;
                };
                let active_mask =
                    scratch_mask.prepare_optional(active_clip, scale, base_transform)?;
                if let Some(fill) = node.fill {
                    let paint = solid_paint(fill, false);
                    pixmap.fill_rect(rect, &paint, base_transform, active_mask);
                }
                if let Some(stroke_color) = node.stroke {
                    let path = rect_path(node.rect)?;
                    let paint = solid_paint(stroke_color, false);
                    let stroke = Stroke {
                        width: fixed_f32(node.stroke_width),
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(&path, &paint, &stroke, base_transform, active_mask);
                }
                if let Some(trace) = trace.as_deref_mut() {
                    trace.push(BackendNodeTrace::Rect(node.clone()));
                }
            }
            SceneNode::Line(node) => {
                let mut builder = PathBuilder::new();
                builder.move_to(fixed_f32(node.x1), fixed_f32(node.y1));
                builder.line_to(fixed_f32(node.x2), fixed_f32(node.y2));
                let Some(path) = builder.finish() else {
                    continue;
                };
                let active_mask =
                    scratch_mask.prepare_optional(active_clip, scale, base_transform)?;
                let paint = solid_paint(node.color, true);
                let stroke = Stroke {
                    width: fixed_f32(node.width),
                    ..Stroke::default()
                };
                pixmap.stroke_path(&path, &paint, &stroke, base_transform, active_mask);
                if let Some(trace) = trace.as_deref_mut() {
                    trace.push(BackendNodeTrace::Line(node.clone()));
                }
            }
            SceneNode::Path(node) => {
                let mut path_trace = trace.is_some().then(|| BackendPathTraceBuilder::new(node));
                let active_mask =
                    scratch_mask.prepare_optional(active_clip, scale, base_transform)?;
                draw_path_node(
                    pixmap,
                    node,
                    base_transform,
                    active_mask,
                    path_trace.as_mut(),
                )?;
                if let (Some(trace), Some(path_trace)) = (trace.as_deref_mut(), path_trace) {
                    trace.push(BackendNodeTrace::Path(
                        path_trace.finish().map_err(trace_error)?,
                    ));
                }
            }
            SceneNode::Image(node) => {
                let active_mask =
                    scratch_mask.prepare_optional(active_clip, scale, base_transform)?;
                draw_image_node(pixmap, node, dpi, active_mask)?;
                if let Some(trace) = trace.as_deref_mut() {
                    trace.push(BackendNodeTrace::Image(backend_image_trace(node)));
                }
            }
            SceneNode::Text(_) => unreachable!("preflight rejects approximate text"),
            SceneNode::GlyphRun(node) => {
                let mut glyph_trace = trace.is_some().then(|| BackendGlyphTraceBuilder::new(node));
                let effective_clip = match active_clip {
                    Some(active_clip) => intersect_rects(active_clip, node.clip_bounds)?,
                    None => normalize_clip(node.clip_bounds),
                };
                let mask = scratch_mask.prepare(effective_clip, scale, base_transform)?;
                if let Some(trace) = glyph_trace.as_mut() {
                    trace.record_clip(node.clip_bounds).map_err(trace_error)?;
                    // PNG cannot serialize an interactive annotation, but it
                    // explicitly acknowledges the same bounded link rectangle
                    // while replaying the node.
                    if let Some(target) = node.hyperlink.as_deref() {
                        trace
                            .record_link(node.clip_bounds, target)
                            .map_err(trace_error)?;
                    }
                }
                let transform =
                    glyph_transform(scale, node.rotation_degrees, node.pivot_x, node.pivot_y);
                for span in &node.paints {
                    let start =
                        usize::try_from(span.command_start).map_err(|_| RenderError::Backend {
                            reason: "invalid_glyph_metadata",
                        })?;
                    let end =
                        usize::try_from(span.command_end).map_err(|_| RenderError::Backend {
                            reason: "invalid_glyph_metadata",
                        })?;
                    let commands = node.commands.get(start..end).ok_or(RenderError::Backend {
                        reason: "invalid_glyph_metadata",
                    })?;
                    if let Some(path) = scene_path_with_trace(commands, |offset, command| {
                        if let Some(trace) = glyph_trace.as_mut() {
                            trace
                                .record_command(
                                    span.command_start + offset as u64,
                                    command,
                                    span.color,
                                )
                                .map_err(trace_error)?;
                        }
                        Ok(())
                    })? {
                        let paint = solid_paint(span.color, true);
                        pixmap.fill_path(&path, &paint, FillRule::Winding, transform, Some(mask));
                    }
                }
                for line in &node.decorations {
                    let mut builder = PathBuilder::new();
                    builder.move_to(fixed_f32(line.x1), fixed_f32(line.y1));
                    builder.line_to(fixed_f32(line.x2), fixed_f32(line.y2));
                    if let Some(path) = builder.finish() {
                        let decoration_paint = solid_paint(line.color, true);
                        let stroke = Stroke {
                            width: fixed_f32(line.width),
                            ..Stroke::default()
                        };
                        pixmap.stroke_path(
                            &path,
                            &decoration_paint,
                            &stroke,
                            transform,
                            Some(mask),
                        );
                        if let Some(trace) = glyph_trace.as_mut() {
                            trace.record_decoration(line).map_err(trace_error)?;
                        }
                    }
                }
                if let (Some(trace), Some(glyph_trace)) = (trace.as_deref_mut(), glyph_trace) {
                    trace.push(BackendNodeTrace::Glyph(
                        glyph_trace.finish().map_err(trace_error)?,
                    ));
                }
            }
        }
    }
    Ok(())
}

fn draw_path_node(
    pixmap: &mut Pixmap,
    node: &PathNode,
    transform: Transform,
    mask: Option<&Mask>,
    mut trace: Option<&mut BackendPathTraceBuilder<'_>>,
) -> Result<(), RenderError> {
    let Some(path) = scene_path_with_trace(&node.commands, |index, command| {
        if let Some(trace) = trace.as_deref_mut() {
            trace.record(index, command).map_err(trace_error)?;
        }
        Ok(())
    })?
    else {
        return Ok(());
    };
    if let Some(fill) = node.fill {
        let paint = solid_paint(fill, true);
        pixmap.fill_path(&path, &paint, FillRule::Winding, transform, mask);
    }
    if let Some(stroke_color) = node.stroke {
        let paint = solid_paint(stroke_color, true);
        let stroke = Stroke {
            width: fixed_f32(node.stroke_width),
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, transform, mask);
    }
    Ok(())
}

fn draw_image_node(
    pixmap: &mut Pixmap,
    node: &ImageNode,
    dpi: u32,
    mask: Option<&Mask>,
) -> Result<(), RenderError> {
    let expected = u64::from(node.pixel_width)
        .checked_mul(u64::from(node.pixel_height))
        .and_then(|value| value.checked_mul(4))
        .ok_or(RenderError::CoordinateOverflow)?;
    if expected != node.rgba.len() as u64 {
        return Err(RenderError::Backend {
            reason: "invalid_image_rgba_length",
        });
    }
    let mut premultiplied = Vec::with_capacity(node.rgba.len());
    for rgba in node.rgba.as_chunks::<4>().0 {
        let alpha = u16::from(rgba[3]);
        for channel in &rgba[..3] {
            premultiplied.push(((u16::from(*channel) * alpha + 127) / 255) as u8);
        }
        premultiplied.push(rgba[3]);
    }
    let size =
        IntSize::from_wh(node.pixel_width, node.pixel_height).ok_or(RenderError::Backend {
            reason: "invalid_image_dimensions",
        })?;
    let source = Pixmap::from_vec(premultiplied, size).ok_or(RenderError::Backend {
        reason: "image_pixmap_allocation",
    })?;
    let dpi_scale = dpi as f64 / 96.0;
    let source_width = f64::from(node.pixel_width);
    let source_height = f64::from(node.pixel_height);
    let scale_x = fixed_f64(node.rect.width) / source_width;
    let scale_y = fixed_f64(node.rect.height) / source_height;
    let left = fixed_f64(node.rect.x);
    let top = fixed_f64(node.rect.y);
    let center_x = left + fixed_f64(node.rect.width) / 2.0;
    let center_y = top + fixed_f64(node.rect.height) / 2.0;
    let radians = f64::from(node.rotation_mdeg) * std::f64::consts::PI / 180_000.0;
    let cosine = radians.cos();
    let sine = radians.sin();
    let translate_x = center_x + cosine * (left - center_x) - sine * (top - center_y);
    let translate_y = center_y + sine * (left - center_x) + cosine * (top - center_y);
    let transform = Transform::from_row(
        (cosine * scale_x * dpi_scale) as f32,
        (sine * scale_x * dpi_scale) as f32,
        (-sine * scale_y * dpi_scale) as f32,
        (cosine * scale_y * dpi_scale) as f32,
        (translate_x * dpi_scale) as f32,
        (translate_y * dpi_scale) as f32,
    );
    let paint = PixmapPaint {
        quality: FilterQuality::Bilinear,
        ..PixmapPaint::default()
    };
    pixmap.draw_pixmap(0, 0, source.as_ref(), &paint, transform, mask);
    Ok(())
}

fn fixed_f64(value: Fixed) -> f64 {
    value.raw() as f64 / FIXED_UNITS_PER_PIXEL as f64
}

/// Rasterize every page independently at one explicit DPI.
pub fn render_print_document_png_pages(
    document: &PrintDocument,
    dpi: u32,
) -> Result<Vec<Vec<u8>>, RenderError> {
    document
        .pages
        .iter()
        .map(|page| render_print_page_png(page, dpi, document))
        .collect()
}

fn scene_path_with_trace<F>(
    commands: &[PathCommand],
    mut record: F,
) -> Result<Option<Path>, RenderError>
where
    F: FnMut(usize, PathCommand) -> Result<(), RenderError>,
{
    if commands.is_empty() {
        return Ok(None);
    }
    let mut builder = PathBuilder::new();
    let mut has_current = false;
    for (index, command) in commands.iter().enumerate() {
        match *command {
            PathCommand::MoveTo { x, y } => {
                builder.move_to(fixed_f32(x), fixed_f32(y));
                has_current = true;
            }
            PathCommand::LineTo { x, y } => {
                if !has_current {
                    return Err(RenderError::Backend {
                        reason: "png_path_without_move",
                    });
                }
                builder.line_to(fixed_f32(x), fixed_f32(y));
            }
            PathCommand::QuadraticTo {
                control_x,
                control_y,
                x,
                y,
            } => {
                if !has_current {
                    return Err(RenderError::Backend {
                        reason: "png_path_without_move",
                    });
                }
                builder.quad_to(
                    fixed_f32(control_x),
                    fixed_f32(control_y),
                    fixed_f32(x),
                    fixed_f32(y),
                );
            }
            PathCommand::CubicTo {
                control1_x,
                control1_y,
                control2_x,
                control2_y,
                x,
                y,
            } => {
                if !has_current {
                    return Err(RenderError::Backend {
                        reason: "png_path_without_move",
                    });
                }
                builder.cubic_to(
                    fixed_f32(control1_x),
                    fixed_f32(control1_y),
                    fixed_f32(control2_x),
                    fixed_f32(control2_y),
                    fixed_f32(x),
                    fixed_f32(y),
                );
            }
            PathCommand::Close => builder.close(),
        }
        record(index, *command)?;
    }
    Ok(builder.finish())
}

fn trace_error(reason: &'static str) -> RenderError {
    RenderError::Backend { reason }
}

fn rect_path(rect: Rect) -> Result<Path, RenderError> {
    let mut builder = PathBuilder::new();
    let right = rect
        .x
        .checked_add(rect.width)
        .ok_or(RenderError::CoordinateOverflow)?;
    let bottom = rect
        .y
        .checked_add(rect.height)
        .ok_or(RenderError::CoordinateOverflow)?;
    builder.move_to(fixed_f32(rect.x), fixed_f32(rect.y));
    builder.line_to(fixed_f32(right), fixed_f32(rect.y));
    builder.line_to(fixed_f32(right), fixed_f32(bottom));
    builder.line_to(fixed_f32(rect.x), fixed_f32(bottom));
    builder.close();
    builder.finish().ok_or(RenderError::Backend {
        reason: "png_rectangle_path",
    })
}

fn normalize_clip(rect: Rect) -> Rect {
    Rect {
        width: if rect.width.raw() > 0 {
            rect.width
        } else {
            Fixed::ZERO
        },
        height: if rect.height.raw() > 0 {
            rect.height
        } else {
            Fixed::ZERO
        },
        ..rect
    }
}

fn intersect_rects(left: Rect, right: Rect) -> Result<Rect, RenderError> {
    let left = normalize_clip(left);
    let right = normalize_clip(right);
    let left_right = left
        .x
        .checked_add(left.width)
        .ok_or(RenderError::CoordinateOverflow)?;
    let left_bottom = left
        .y
        .checked_add(left.height)
        .ok_or(RenderError::CoordinateOverflow)?;
    let right_right = right
        .x
        .checked_add(right.width)
        .ok_or(RenderError::CoordinateOverflow)?;
    let right_bottom = right
        .y
        .checked_add(right.height)
        .ok_or(RenderError::CoordinateOverflow)?;
    let x = Fixed::from_raw(left.x.raw().max(right.x.raw()));
    let y = Fixed::from_raw(left.y.raw().max(right.y.raw()));
    let end_x = left_right.raw().min(right_right.raw());
    let end_y = left_bottom.raw().min(right_bottom.raw());
    let width = if end_x <= x.raw() {
        Fixed::ZERO
    } else {
        Fixed::from_raw(
            end_x
                .checked_sub(x.raw())
                .ok_or(RenderError::CoordinateOverflow)?,
        )
    };
    let height = if end_y <= y.raw() {
        Fixed::ZERO
    } else {
        Fixed::from_raw(
            end_y
                .checked_sub(y.raw())
                .ok_or(RenderError::CoordinateOverflow)?,
        )
    };
    Ok(Rect {
        x,
        y,
        width,
        height,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DirtyPixelRect {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

/// Reusable page-sized raster clip mask.
///
/// At most one [`Mask`] is allocated per PNG page regardless of `GlyphRun`
/// count or `ClipGroup` nesting depth. Clearing only the previously rasterized
/// clip's conservative pixel bounding box keeps per-cell updates proportional
/// to the clip area rather than the full page.
struct ScratchClipMask {
    width: u32,
    height: u32,
    mask: Option<Mask>,
    current_clip: Option<Rect>,
    dirty: Option<DirtyPixelRect>,
    #[cfg(test)]
    allocations: usize,
}

impl ScratchClipMask {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            mask: None,
            current_clip: None,
            dirty: None,
            #[cfg(test)]
            allocations: 0,
        }
    }

    fn prepare_optional(
        &mut self,
        rect: Option<Rect>,
        scale: f32,
        transform: Transform,
    ) -> Result<Option<&Mask>, RenderError> {
        rect.map(|rect| self.prepare(rect, scale, transform))
            .transpose()
    }

    fn prepare(
        &mut self,
        rect: Rect,
        scale: f32,
        transform: Transform,
    ) -> Result<&Mask, RenderError> {
        let normalized = if rect.width.raw() <= 0 || rect.height.raw() <= 0 {
            Rect {
                x: Fixed::ZERO,
                y: Fixed::ZERO,
                width: Fixed::ZERO,
                height: Fixed::ZERO,
            }
        } else {
            rect
        };
        if self.current_clip != Some(normalized) || self.mask.is_none() {
            let path = if normalized.width.raw() > 0 && normalized.height.raw() > 0 {
                Some(rect_path(normalized)?)
            } else {
                None
            };
            let mask = match self.mask.as_mut() {
                Some(mask) => mask,
                None => {
                    let mask = Mask::new(self.width, self.height).ok_or(RenderError::Backend {
                        reason: "png_clip_allocation",
                    })?;
                    #[cfg(test)]
                    {
                        self.allocations += 1;
                    }
                    self.mask.insert(mask)
                }
            };
            if let Some(dirty) = self.dirty.take() {
                let stride = self.width as usize;
                let data = mask.data_mut();
                for y in dirty.y0..dirty.y1 {
                    let row_start = y * stride;
                    data[row_start + dirty.x0..row_start + dirty.x1].fill(0);
                }
            }
            if let Some(path) = path {
                mask.fill_path(&path, FillRule::Winding, false, transform);
                self.dirty = Some(dirty_pixel_rect(normalized, scale, self.width, self.height));
            }
            self.current_clip = Some(normalized);
        }
        self.mask.as_ref().ok_or(RenderError::Backend {
            reason: "png_clip_allocation",
        })
    }
}

fn dirty_pixel_rect(rect: Rect, scale: f32, width: u32, height: u32) -> DirtyPixelRect {
    let x0 = fixed_f32(rect.x) * scale;
    let y0 = fixed_f32(rect.y) * scale;
    let x1 = fixed_f32(Fixed::from_raw(
        rect.x.raw().saturating_add(rect.width.raw()),
    )) * scale;
    let y1 = fixed_f32(Fixed::from_raw(
        rect.y.raw().saturating_add(rect.height.raw()),
    )) * scale;
    if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
        return DirtyPixelRect {
            x0: 0,
            y0: 0,
            x1: width as usize,
            y1: height as usize,
        };
    }
    let clamp = |value: f32, bound: u32| -> usize {
        if value <= 0.0 {
            0
        } else if value >= bound as f32 {
            bound as usize
        } else {
            value as usize
        }
    };
    let left = clamp(x0.floor() - 2.0, width);
    let top = clamp(y0.floor() - 2.0, height);
    let right = clamp(x1.ceil() + 2.0, width).max(left);
    let bottom = clamp(y1.ceil() + 2.0, height).max(top);
    DirtyPixelRect {
        x0: left,
        y0: top,
        x1: right,
        y1: bottom,
    }
}

fn glyph_transform(scale: f32, degrees: i16, pivot_x: Fixed, pivot_y: Fixed) -> Transform {
    if degrees == 0 {
        return Transform::from_scale(scale, scale);
    }
    let radians = f32::from(degrees).to_radians();
    let cosine = radians.cos();
    let sine = radians.sin();
    let x = fixed_f32(pivot_x);
    let y = fixed_f32(pivot_y);
    let tx = x - cosine * x + sine * y;
    let ty = y - sine * x - cosine * y;
    Transform::from_row(
        scale * cosine,
        scale * sine,
        -scale * sine,
        scale * cosine,
        scale * tx,
        scale * ty,
    )
}

fn sk_rect(rect: Rect) -> Option<SkRect> {
    SkRect::from_xywh(
        fixed_f32(rect.x),
        fixed_f32(rect.y),
        fixed_f32(rect.width),
        fixed_f32(rect.height),
    )
}

fn color(rgb: Rgb) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba8(rgb.red, rgb.green, rgb.blue, 255)
}

fn solid_paint(rgb: Rgb, anti_alias: bool) -> Paint<'static> {
    let mut paint = Paint {
        anti_alias,
        ..Paint::default()
    };
    paint.set_color(color(rgb));
    paint
}

fn fixed_f32(value: Fixed) -> f32 {
    value.raw() as f32 / FIXED_UNITS_PER_PIXEL as f32
}

fn raster_dimension(value: Fixed, dpi: u32) -> Result<u32, RenderError> {
    if value.raw() <= 0 {
        return Err(RenderError::Backend {
            reason: "png_empty_dimension",
        });
    }
    let numerator = i128::from(value.raw())
        .checked_mul(i128::from(dpi))
        .ok_or(RenderError::CoordinateOverflow)?;
    let denominator = i128::from(FIXED_UNITS_PER_PIXEL * 96);
    let pixels = numerator
        .checked_add(denominator - 1)
        .and_then(|number| number.checked_div(denominator))
        .ok_or(RenderError::CoordinateOverflow)?;
    u32::try_from(pixels).map_err(|_| RenderError::CoordinateOverflow)
}

fn enforce(kind: LimitKind, limit: u64, actual: u64) -> Result<(), RenderError> {
    if actual > limit {
        Err(RenderError::LimitExceeded {
            kind,
            limit,
            actual,
        })
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn raster_dimensions_round_up_exactly() {
        assert_eq!(raster_dimension(Fixed::from_pixels(96), 300).unwrap(), 300);
        assert_eq!(raster_dimension(Fixed::from_raw(1), 96).unwrap(), 1);
    }

    #[test]
    fn rgba_image_alpha_composites_into_raster_surface() {
        let mut pixmap = Pixmap::new(4, 4).unwrap();
        pixmap.fill(tiny_skia::Color::WHITE);
        draw_image_node(
            &mut pixmap,
            &ImageNode {
                rect: Rect {
                    x: Fixed::ZERO,
                    y: Fixed::ZERO,
                    width: Fixed::from_pixels(4),
                    height: Fixed::from_pixels(4),
                },
                pixel_width: 1,
                pixel_height: 1,
                rgba: Arc::from([255, 0, 0, 128]),
                rotation_mdeg: 0,
                alt_text: None,
            },
            96,
            None,
        )
        .unwrap();
        let pixel = pixmap.pixel(2, 2).unwrap();
        assert_eq!(pixel.alpha(), 255);
        assert_eq!(pixel.red(), 255);
        assert!((126..=128).contains(&pixel.green()));
        assert!((126..=128).contains(&pixel.blue()));
    }

    fn test_glyph_run(
        text: &str,
        clip_bounds: Rect,
        rect_x: i64,
        rect_y: i64,
        color: Rgb,
        rotation_degrees: i16,
    ) -> crate::scene::GlyphRunNode {
        let x0 = Fixed::from_pixels(rect_x);
        let y0 = Fixed::from_pixels(rect_y);
        let x1 = Fixed::from_pixels(rect_x + 12);
        let y1 = Fixed::from_pixels(rect_y + 10);
        let commands = vec![
            PathCommand::MoveTo { x: x0, y: y0 },
            PathCommand::LineTo { x: x1, y: y0 },
            PathCommand::LineTo { x: x1, y: y1 },
            PathCommand::LineTo { x: x0, y: y1 },
            PathCommand::Close,
        ];
        let node = crate::scene::GlyphRunNode {
            text: text.to_string(),
            clip_bounds,
            commands,
            clusters: vec![crate::scene::GlyphCluster {
                source_start: 0,
                source_end: text.len() as u64,
                command_start: 0,
                command_end: 5,
            }],
            cluster_metrics: Vec::new(),
            semantic_groups: Vec::new(),
            paints: vec![crate::scene::GlyphPaint {
                command_start: 0,
                command_end: 5,
                color,
            }],
            decorations: vec![crate::scene::LineNode {
                x1: x0,
                y1,
                x2: x1,
                y2: y1,
                color,
                width: Fixed::from_pixels(1),
            }],
            color,
            rotation_degrees,
            pivot_x: x0,
            pivot_y: y0,
            hyperlink: None,
            glyphs: Vec::new(),
            font_faces: Vec::new(),
        };
        assert!(node.metadata_is_valid());
        node
    }

    fn fresh_clip_mask(width: u32, height: u32, rect: Rect, transform: Transform) -> Mask {
        let mut mask = Mask::new(width, height).unwrap();
        if rect.width.raw() > 0 && rect.height.raw() > 0 {
            let path = rect_path(rect).unwrap();
            mask.fill_path(&path, FillRule::Winding, false, transform);
        }
        mask
    }

    fn draw_reference_fresh_masks(
        pixmap: &mut Pixmap,
        nodes: &[SceneNode],
        width: u32,
        height: u32,
        scale: f32,
        base_transform: Transform,
        active_clip: Option<Rect>,
    ) {
        let active_mask =
            active_clip.map(|clip| fresh_clip_mask(width, height, clip, base_transform));
        for node in nodes {
            match node {
                SceneNode::ClipGroup(group) => {
                    let nested = match active_clip {
                        Some(active) => intersect_rects(active, group.clip).unwrap(),
                        None => normalize_clip(group.clip),
                    };
                    draw_reference_fresh_masks(
                        pixmap,
                        &group.nodes,
                        width,
                        height,
                        scale,
                        base_transform,
                        Some(nested),
                    );
                }
                SceneNode::Rect(node) => {
                    let rect = sk_rect(node.rect).unwrap();
                    if let Some(fill) = node.fill {
                        pixmap.fill_rect(
                            rect,
                            &solid_paint(fill, false),
                            base_transform,
                            active_mask.as_ref(),
                        );
                    }
                }
                SceneNode::GlyphRun(node) => {
                    let effective = match active_clip {
                        Some(active) => intersect_rects(active, node.clip_bounds).unwrap(),
                        None => normalize_clip(node.clip_bounds),
                    };
                    let mask = fresh_clip_mask(width, height, effective, base_transform);
                    let transform =
                        glyph_transform(scale, node.rotation_degrees, node.pivot_x, node.pivot_y);
                    for span in &node.paints {
                        let commands =
                            &node.commands[span.command_start as usize..span.command_end as usize];
                        if let Some(path) = scene_path_with_trace(commands, |_, _| Ok(())).unwrap()
                        {
                            pixmap.fill_path(
                                &path,
                                &solid_paint(span.color, true),
                                FillRule::Winding,
                                transform,
                                Some(&mask),
                            );
                        }
                    }
                    for line in &node.decorations {
                        let mut builder = PathBuilder::new();
                        builder.move_to(fixed_f32(line.x1), fixed_f32(line.y1));
                        builder.line_to(fixed_f32(line.x2), fixed_f32(line.y2));
                        if let Some(path) = builder.finish() {
                            pixmap.stroke_path(
                                &path,
                                &solid_paint(line.color, true),
                                &Stroke {
                                    width: fixed_f32(line.width),
                                    ..Stroke::default()
                                },
                                transform,
                                Some(&mask),
                            );
                        }
                    }
                }
                _ => unreachable!("test uses only ClipGroup, Rect, and GlyphRun"),
            }
        }
    }

    #[test]
    fn scratch_clip_mask_matches_fresh_masks_and_allocates_once() {
        let mut deeply_nested = vec![SceneNode::GlyphRun(test_glyph_run(
            "deep",
            Rect {
                x: Fixed::from_pixels(20),
                y: Fixed::from_pixels(20),
                width: Fixed::from_pixels(16),
                height: Fixed::from_pixels(12),
            },
            18,
            18,
            Rgb::new(0, 120, 200),
            15,
        ))];
        for depth in 0..24 {
            deeply_nested = vec![SceneNode::ClipGroup(crate::scene::ClipGroupNode {
                clip: Rect {
                    x: Fixed::from_pixels(4 + depth / 4),
                    y: Fixed::from_pixels(4 + depth / 4),
                    width: Fixed::from_pixels(40 - depth / 2),
                    height: Fixed::from_pixels(40 - depth / 2),
                },
                nodes: deeply_nested,
            })];
        }
        let nodes = vec![
            SceneNode::GlyphRun(test_glyph_run(
                "cell-a",
                Rect {
                    x: Fixed::from_pixels(2),
                    y: Fixed::from_pixels(2),
                    width: Fixed::from_pixels(8),
                    height: Fixed::from_pixels(8),
                },
                0,
                0,
                Rgb::new(200, 20, 20),
                0,
            )),
            SceneNode::ClipGroup(crate::scene::ClipGroupNode {
                clip: Rect {
                    x: Fixed::from_pixels(10),
                    y: Fixed::from_pixels(10),
                    width: Fixed::from_pixels(20),
                    height: Fixed::from_pixels(20),
                },
                nodes: vec![
                    SceneNode::Rect(crate::scene::RectNode {
                        rect: Rect {
                            x: Fixed::from_pixels(5),
                            y: Fixed::from_pixels(5),
                            width: Fixed::from_pixels(30),
                            height: Fixed::from_pixels(30),
                        },
                        fill: Some(Rgb::new(220, 235, 250)),
                        stroke: None,
                        stroke_width: Fixed::ZERO,
                    }),
                    SceneNode::GlyphRun(test_glyph_run(
                        "clipped",
                        Rect {
                            x: Fixed::from_pixels(14),
                            y: Fixed::from_pixels(14),
                            width: Fixed::from_pixels(10),
                            height: Fixed::from_pixels(8),
                        },
                        12,
                        12,
                        Rgb::new(10, 140, 40),
                        0,
                    )),
                    SceneNode::ClipGroup(crate::scene::ClipGroupNode {
                        // Disjoint intersection produces an empty clip.
                        clip: Rect {
                            x: Fixed::from_pixels(40),
                            y: Fixed::from_pixels(40),
                            width: Fixed::from_pixels(10),
                            height: Fixed::from_pixels(10),
                        },
                        nodes: vec![SceneNode::GlyphRun(test_glyph_run(
                            "invisible",
                            Rect {
                                x: Fixed::from_pixels(40),
                                y: Fixed::from_pixels(40),
                                width: Fixed::from_pixels(10),
                                height: Fixed::from_pixels(10),
                            },
                            40,
                            40,
                            Rgb::new(255, 0, 255),
                            0,
                        ))],
                    }),
                ],
            }),
            deeply_nested.pop().unwrap(),
        ];

        let dpi = 144_u32;
        let scale = dpi as f32 / 96.0;
        let width = 96_u32;
        let height = 96_u32;
        let transform = Transform::from_scale(scale, scale);

        let mut actual = Pixmap::new(width, height).unwrap();
        actual.fill(tiny_skia::Color::WHITE);
        let mut scratch = ScratchClipMask::new(width, height);
        draw_scene_nodes(
            &mut actual,
            &nodes,
            dpi,
            scale,
            transform,
            None,
            &mut scratch,
            None,
            0,
        )
        .unwrap();

        let mut expected = Pixmap::new(width, height).unwrap();
        expected.fill(tiny_skia::Color::WHITE);
        draw_reference_fresh_masks(&mut expected, &nodes, width, height, scale, transform, None);

        assert_eq!(actual.data(), expected.data());
        assert_eq!(scratch.allocations, 1);

        // Clearing the final dirty rect via an empty clip must leave zero stale bytes.
        let cleared = scratch
            .prepare(
                Rect {
                    x: Fixed::ZERO,
                    y: Fixed::ZERO,
                    width: Fixed::ZERO,
                    height: Fixed::ZERO,
                },
                scale,
                transform,
            )
            .unwrap();
        assert!(cleared.data().iter().all(|&byte| byte == 0));
    }
}
