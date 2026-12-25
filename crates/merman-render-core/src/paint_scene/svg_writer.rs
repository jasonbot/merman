//! Typed scene SVG serialization. Shared admission is owned by the scene and bounded sink.

use super::*;
use std::collections::HashMap;
use std::fmt::Write;

use crate::svg_output::{BoundedSvgOutput, SVG_TYPOGRAPHY_DEFAULTS, SvgOutput, XmlTextOutput};
use crate::xml::escape_attr_display;

/// Emits the complete SVG through the existing exact-byte sink under the caller's operation.
///
/// Dimensions and the resolved canvas must already reflect the family's root policy. The root,
/// optional metadata, and optional canvas are each written here once. The result is not a
/// standalone portability or native export receipt. The caller still owns terminal admission.
pub fn write_svg(
    scene: &PaintScene<'_>,
    diagram_id: SvgId<'_>,
    meter: &OperationWorkMeter,
) -> Result<String> {
    write_svg_with_edge_layers(scene, diagram_id, meter, SceneEdgeLayers::default())
}

/// Emits the same compact scene with optional surface-aware passes for its edge paths.
pub fn write_svg_with_edge_layers(
    scene: &PaintScene<'_>,
    diagram_id: SvgId<'_>,
    meter: &OperationWorkMeter,
    layers: SceneEdgeLayers<'_>,
) -> Result<String> {
    write_svg_with_edge_layers_and_options(
        scene,
        diagram_id,
        meter,
        layers,
        SceneSvgWriteOptions::default(),
    )
}

/// Compact scene emission switches.
#[derive(Debug, Clone, Copy, Default)]
pub struct SceneSvgWriteOptions {
    /// Paint each marker as explicit path geometry instead of a `<marker>` element reference.
    /// For renderers without marker support (androidsvg, SVGView): the visible output matches
    /// what a conformant renderer draws, because placement replicates the SVG marker rules.
    pub inline_markers: bool,
}

/// Emits with edge layers and emission switches.
pub fn write_svg_with_edge_layers_and_options(
    scene: &PaintScene<'_>,
    diagram_id: SvgId<'_>,
    meter: &OperationWorkMeter,
    layers: SceneEdgeLayers<'_>,
    options: SceneSvgWriteOptions,
) -> Result<String> {
    let estimated_items: usize = scene
        .groups
        .iter()
        .map(|group| group.items.len())
        .sum::<usize>()
        .saturating_add(scene.markers.len());
    let mut writer = SceneSvgWriter::new(diagram_id, meter, scene.markers.len(), options);
    writer
        .out
        .hint_additional_capacity(estimated_items.saturating_mul(200).saturating_add(512));
    writer.out.observe_operation()?;
    writer.root(scene, layers)?;
    writer.out.finish()
}

enum CachedFontFamily {
    Generic(GenericFontFamily),
    Named(String),
}

impl CachedFontFamily {
    fn matches(&self, other: SceneFontFamily<'_>) -> bool {
        match (self, other) {
            (Self::Generic(left), SceneFontFamily::Generic(right)) => *left == right,
            (Self::Named(left), SceneFontFamily::Named(right)) => left == right,
            _ => false,
        }
    }

    fn from_scene(family: SceneFontFamily<'_>) -> Self {
        match family {
            SceneFontFamily::Generic(generic) => Self::Generic(generic),
            SceneFontFamily::Named(name) => Self::Named(name.to_owned()),
        }
    }
}

struct CachedFontFamilies {
    families: Vec<CachedFontFamily>,
    escaped_attr: String,
}

impl CachedFontFamilies {
    fn matches(&self, families: &[SceneFontFamily<'_>]) -> bool {
        self.families.len() == families.len()
            && self
                .families
                .iter()
                .zip(families.iter())
                .all(|(cached, candidate)| cached.matches(*candidate))
    }
}

struct SceneSvgWriter<'a, 'id> {
    out: BoundedSvgOutput<'a>,
    meter: &'a OperationWorkMeter,
    scope: SvgId<'id>,
    marker_count: usize,
    inline_markers: bool,
    retained_markers: Vec<InlineMarkerDef>,
    elements: usize,
    cached_font_families: Option<CachedFontFamilies>,
    group_clips: HashMap<[u64; 4], usize>,
    numbers: [CachedDecimal; DECIMAL_CACHE_SIZE],
}

/// An owned copy of a marker definition, retained when markers paint inline.
#[derive(Clone)]
struct InlineMarkerDef {
    parts: Vec<(Vec<ScenePathCommand>, ScenePaint)>,
    view_box: Option<SceneBox>,
    reference: [f64; 2],
    width: f64,
    height: f64,
    units: SceneMarkerUnits,
    orient: SceneMarkerOrient,
    round_stroke: bool,
}

impl InlineMarkerDef {
    fn retain(marker: &SceneMarker<'_>) -> Self {
        Self {
            parts: std::iter::once((marker.commands, marker.paint))
                .chain(
                    marker
                        .extra_parts
                        .iter()
                        .map(|part| (part.commands, part.paint)),
                )
                .map(|(commands, paint)| (commands.to_vec(), paint))
                .collect(),
            view_box: marker.view_box,
            reference: marker.reference,
            width: marker.width,
            height: marker.height,
            units: marker.units,
            orient: marker.orient,
            round_stroke: marker.round_stroke,
        }
    }
}

#[derive(Clone, Copy)]
struct WindowRef {
    group: usize,
    item: usize,
    has_mask: bool,
}

struct AttributeVote<T> {
    candidate: Option<T>,
    balance: usize,
    matches: usize,
    total: usize,
}

impl<T> Default for AttributeVote<T> {
    fn default() -> Self {
        Self {
            candidate: None,
            balance: 0,
            matches: 0,
            total: 0,
        }
    }
}

impl<T: Copy + PartialEq> AttributeVote<T> {
    fn observe<const VERIFY: bool>(&mut self, value: T) {
        let matches = self.candidate == Some(value);
        if VERIFY {
            self.matches += usize::from(matches);
        } else if self.balance == 0 {
            self.candidate = Some(value);
            self.balance = 1;
        } else if matches {
            self.balance += 1;
        } else {
            self.balance -= 1;
        }
        if !VERIFY {
            self.total += 1;
        }
    }

    fn unanimous(&self) -> bool {
        self.balance == self.total
    }

    fn finish_unanimous(&mut self) {
        self.matches = self.total;
    }

    fn shared(&self) -> Option<T> {
        self.candidate
            .filter(|_| self.matches >= 2 && self.matches >= self.total.div_ceil(2))
    }
}

#[derive(Default)]
struct GroupAttributes<'a> {
    fill: AttributeVote<Option<SceneColor>>,
    stroke: AttributeVote<Option<SceneColor>>,
    width: AttributeVote<f64>,
    families: AttributeVote<&'a [SceneFontFamily<'a>]>,
    size: AttributeVote<f64>,
    style: AttributeVote<FontStyle>,
    weight: AttributeVote<Option<u16>>,
    implicit_weight: bool,
    anchor: AttributeVote<SceneTextAnchor>,
    markers: [Option<SceneMarkerRef>; 2],
}

impl<'a> GroupAttributes<'a> {
    fn collect(
        items: &'a [SceneItem<'a>],
        meter: &OperationWorkMeter,
        allow_markers: bool,
    ) -> Result<Self> {
        let mut attributes = Self::default();
        if items.len() < 2 {
            return Ok(attributes);
        }

        // Windows emit inline clip and mask geometry whose paint must remain independent.
        meter.charge_emit_work(items.len().saturating_mul(3))?;
        if allow_markers && let SceneItem::Path(path) = items[0] {
            attributes.markers = [path.start_marker, path.end_marker];
        }
        // Find majority candidates using constant storage, then verify their frequencies.
        let independent_paint = attributes.scan::<false>(items, true, meter)?;
        if independent_paint {
            attributes.fill = AttributeVote::default();
            attributes.stroke = AttributeVote::default();
            attributes.width = AttributeVote::default();
        }
        if attributes.unanimous() {
            // The balance reaches the total only if every observation matches the first.
            // Unobserved attributes and single observations cannot produce a shared value.
            for _ in (0..items.len()).step_by(64) {
                meter.checkpoint(OperationPhase::Emit)?;
            }
            attributes.finish_unanimous();
        } else {
            attributes.scan::<true>(items, !independent_paint, meter)?;
        }
        Ok(attributes)
    }

    fn unanimous(&self) -> bool {
        self.fill.unanimous()
            && self.stroke.unanimous()
            && self.width.unanimous()
            && self.families.unanimous()
            && self.size.unanimous()
            && self.style.unanimous()
            && self.weight.unanimous()
            && self.anchor.unanimous()
    }

    fn finish_unanimous(&mut self) {
        self.fill.finish_unanimous();
        self.stroke.finish_unanimous();
        self.width.finish_unanimous();
        self.families.finish_unanimous();
        self.size.finish_unanimous();
        self.style.finish_unanimous();
        self.weight.finish_unanimous();
        self.anchor.finish_unanimous();
    }

    fn scan<const VERIFY: bool>(
        &mut self,
        items: &[SceneItem<'a>],
        allow_paint: bool,
        meter: &OperationWorkMeter,
    ) -> Result<bool> {
        let mut independent_paint = false;
        for (index, item) in items.iter().enumerate() {
            if index.is_multiple_of(64) {
                meter.checkpoint(OperationPhase::Emit)?;
            }
            if !VERIFY {
                independent_paint |= matches!(item, SceneItem::WindowedPath { .. });
                if self.markers != [None; 2]
                    && !matches!(item, SceneItem::Path(path)
                        if [path.start_marker, path.end_marker] == self.markers)
                {
                    self.markers = [None; 2];
                }
            }
            let paint = match *item {
                SceneItem::Rect(rect) | SceneItem::ViewportRect { rect, .. } => rect.paint,
                SceneItem::Circle(circle) => circle.paint,
                SceneItem::Ellipse(ellipse) => ellipse.paint,
                SceneItem::Polygon(polygon) => polygon.paint,
                SceneItem::Path(path)
                | SceneItem::ViewportPath { path, .. }
                | SceneItem::WindowedPath { path, .. } => path.paint,
                SceneItem::Text(text) => self.text::<VERIFY>(text.style, text.anchor, true),
                SceneItem::TextRuns(text) => self.text::<VERIFY>(text.style, text.anchor, true),
                #[cfg(feature = "lean-text-layout")]
                SceneItem::TextWithFontStack { text, .. } => {
                    self.text::<VERIFY>(text.style, text.anchor, false)
                }
            };
            if allow_paint {
                self.fill.observe::<VERIFY>(paint.fill);
                self.stroke
                    .observe::<VERIFY>(paint.stroke.map(|stroke| stroke.color));
                if let Some(stroke) = paint.stroke {
                    self.width.observe::<VERIFY>(stroke.width);
                }
            }
        }
        Ok(independent_paint)
    }

    fn text<const VERIFY: bool>(
        &mut self,
        style: SceneTextStyle<'a>,
        anchor: SceneTextAnchor,
        typed_family: bool,
    ) -> ScenePaint {
        // Bound comparisons independently of the later serialization validation.
        if typed_family
            && style.families.len() <= 32
            && style.families.iter().all(|family| match family {
                SceneFontFamily::Generic(_) => true,
                SceneFontFamily::Named(name) => name.len() <= 256,
            })
        {
            self.families.observe::<VERIFY>(style.families);
        }
        self.size.observe::<VERIFY>(style.size);
        self.style.observe::<VERIFY>(style.style);
        self.weight.observe::<VERIFY>(style.weight);
        self.implicit_weight |= style.weight.is_none();
        self.anchor.observe::<VERIFY>(anchor);
        ScenePaint {
            fill: Some(style.fill),
            stroke: None,
        }
    }

    fn weight(&self) -> Option<u16> {
        if self.implicit_weight {
            None
        } else {
            self.weight.shared().flatten()
        }
    }
}

fn text_anchor_attribute(anchor: SceneTextAnchor) -> &'static str {
    match anchor {
        SceneTextAnchor::Start => "start",
        SceneTextAnchor::Middle => "middle",
        SceneTextAnchor::End => "end",
    }
}

// On a layered diagram, many coordinates share a row or a column. Cache the
// exact Display spelling for the duration of this document, with bounded storage.
const DECIMAL_CACHE_SIZE: usize = 256;

#[derive(Clone, Copy, Default)]
struct CachedDecimal {
    bits: u64,
    bytes: [u8; 32],
    len: usize,
}

impl fmt::Write for CachedDecimal {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        let end = self.len + value.len();
        self.bytes
            .get_mut(self.len..end)
            .ok_or(fmt::Error)?
            .copy_from_slice(value.as_bytes());
        self.len = end;
        Ok(())
    }
}

struct PathOperand(CanonicalNumber);

impl fmt::Display for PathOperand {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.0.is_negative() {
            out.write_str(" ")?;
        }
        self.0.fmt(out)
    }
}

impl<'a, 'id> SceneSvgWriter<'a, 'id> {
    fn new(
        scope: SvgId<'id>,
        meter: &'a OperationWorkMeter,
        marker_count: usize,
        options: SceneSvgWriteOptions,
    ) -> Self {
        Self {
            out: BoundedSvgOutput::new(meter),
            meter,
            scope,
            marker_count,
            inline_markers: options.inline_markers,
            retained_markers: Vec::new(),
            elements: 0,
            cached_font_families: None,
            group_clips: HashMap::new(),
            numbers: [CachedDecimal::default(); DECIMAL_CACHE_SIZE],
        }
    }

    fn output_error(&mut self) -> Error {
        self.out
            .checkpoint()
            .err()
            .unwrap_or_else(|| invalid("formatting failed"))
    }

    #[inline]
    fn write_str(&mut self, text: &str) -> Result<()> {
        if self.out.try_write_within_credit(text) {
            return Ok(());
        }
        self.out.write_str(text).map_err(|_| self.output_error())
    }

    fn emit(&mut self, arguments: fmt::Arguments<'_>) -> Result<()> {
        self.out
            .write_fmt(arguments)
            .map_err(|_| self.output_error())
    }

    #[inline]
    fn number(&mut self, number: CanonicalNumber) -> Result<()> {
        let bits = number.value().to_bits();
        let mixed = bits ^ (bits >> 14) ^ (bits >> 29) ^ (bits >> 48);
        let slot = &mut self.numbers[mixed as usize & (DECIMAL_CACHE_SIZE - 1)];
        if slot.len == 0 || slot.bits != bits {
            slot.len = 0;
            if number.write_decimal(slot).is_err() {
                slot.len = 0;
                return self.emit(format_args!("{number}"));
            }
            slot.bits = bits;
        }
        let text = std::str::from_utf8(&slot.bytes[..slot.len]).expect("decimal is UTF-8");
        if self.out.try_write_within_credit(text) {
            return Ok(());
        }
        self.out.write_str(text).map_err(|_| self.output_error())
    }

    #[inline]
    fn path_operands(&mut self, operator: &str, operands: &[CanonicalNumber]) -> Result<()> {
        self.write_str(operator)?;
        for (index, &number) in operands.iter().enumerate() {
            if index != 0 && !number.is_negative() {
                self.write_str(" ")?;
            }
            self.number(number)?;
        }
        Ok(())
    }

    #[inline]
    fn number_attributes(
        &mut self,
        element: &str,
        attributes: &[(&str, CanonicalNumber)],
    ) -> Result<()> {
        self.write_str(element)?;
        for &(prefix, number) in attributes {
            self.write_str(prefix)?;
            self.number(number)?;
        }
        self.write_str(r#"""#)
    }

    fn elements(&mut self, count: usize) -> Result<()> {
        self.meter.charge_emit_work(count)?;
        self.elements = self
            .elements
            .checked_add(count)
            .ok_or_else(|| invalid("element count overflow"))?;
        self.meter
            .preflight_svg_element_count(self.elements, OperationPhase::Emit)?;
        Ok(())
    }

    fn text_content(&mut self, text: &str) -> Result<()> {
        self.meter.charge_emit_work(text.len().div_ceil(64))?;
        // Leave long runs to the XML writer's chunked cancellation checks.
        if text.len() <= 128
            && text
                .as_bytes()
                .iter()
                .all(|&byte| (b' '..=b'~').contains(&byte) && !matches!(byte, b'&' | b'<' | b']'))
        {
            return self.write_str(text);
        }
        let written = XmlTextOutput::new(&mut self.out).write_str(text);
        written.map_err(|_| self.output_error())
    }

    fn root(&mut self, scene: &PaintScene<'_>, layers: SceneEdgeLayers<'_>) -> Result<()> {
        let viewport = scene.viewport;
        let scope = self.scope;
        let view_box = ViewBox::new(viewport.view_box)?;
        let [width, height] = positive_size(viewport.width, viewport.height)?;
        self.elements(1)?;
        self.emit(format_args!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" id="{scope}" viewBox="{view_box}" width="{width}" height="{height}" style="{SVG_TYPOGRAPHY_DEFAULTS}""#
        ))?;
        if scene.metadata.title.is_some() {
            self.emit(format_args!(r#" aria-labelledby="{scope}-scene-title""#))?;
        }
        if scene.metadata.description.is_some() {
            self.emit(format_args!(
                r#" aria-describedby="{scope}-scene-description""#
            ))?;
        }
        self.write_str(">")?;
        if let Some(title) = scene.metadata.title {
            self.elements(1)?;
            self.emit(format_args!(r#"<title id="{scope}-scene-title">"#))?;
            self.text_content(title)?;
            self.write_str("</title>")?;
        }
        if let Some(description) = scene.metadata.description {
            self.elements(1)?;
            self.emit(format_args!(r#"<desc id="{scope}-scene-description">"#))?;
            self.text_content(description)?;
            self.write_str("</desc>")?;
        }
        if let Some(canvas) = viewport.canvas {
            let fill = checked_color(canvas)?;
            let rect = RectAttributes(viewport.view_box);
            self.elements(1)?;
            self.emit(format_args!(
                r#"<rect {rect} aria-hidden="true" pointer-events="none" data-scene-role="canvas""#
            ))?;
            self.color("fill", fill)?;
            self.write_str("/>")?;
        }
        if !scene.markers.is_empty() || !layers.clips.is_empty() {
            self.elements(1)?;
            self.write_str("<defs>")?;
            for (index, marker) in scene.markers.iter().enumerate() {
                self.marker(index, *marker)?;
            }
            self.meter.charge_emit_work(layers.clips.len())?;
            for (index, clip) in layers.clips.iter().enumerate() {
                if let Some(clip) = clip {
                    self.surface_clip(index, *clip)?;
                }
            }
            self.write_str("</defs>")?;
        }
        let mut edge_layers = (!layers.paths.is_empty()).then(|| layers.paths.iter());
        let mut index = 0;
        for_each_paint_group(scene, |group| {
            let group_layers = if matches!(group.role, SceneRole::Edge) {
                edge_layers.as_mut()
            } else {
                None
            };
            self.group(index, group, layers.clips, group_layers)?;
            index += 1;
            Ok(())
        })?;
        if edge_layers.is_some_and(|mut paths| paths.next().is_some()) {
            return Err(invalid("edge layers refer to absent paths"));
        }
        self.write_str("</svg>")
    }

    fn group(
        &mut self,
        index: usize,
        group: SceneGroup<'_>,
        clips: &[Option<SceneSurfaceClip>],
        mut edge_layers: Option<&mut std::slice::Iter<'_, &[SceneEdgeLayer]>>,
    ) -> Result<()> {
        if group.items.is_empty() {
            self.meter.charge_emit_work(1)?;
            if let Some(effects) = group.effects {
                if let Some(clip) = effects.clip {
                    validate_box(clip)?;
                }
                if let Some(transform) = effects.transform {
                    group_transform_values(transform)?;
                }
                if let Some(opacity) = effects.opacity {
                    validate_group_opacity(opacity)?;
                }
            }
            return Ok(());
        }
        let clip_id = group
            .effects
            .and_then(|effects| effects.clip)
            .map(|clip| self.group_clip(index, clip))
            .transpose()?;
        self.elements(1)?;
        let scope = self.scope;
        let role = group.role.as_str();
        self.emit(format_args!(r#"<g data-scene-role="{role}""#))?;
        if matches!(group.role, SceneRole::Depth) {
            self.write_str(r#" aria-hidden="true" pointer-events="none""#)?;
        }
        if let Some(id) = group.id {
            self.emit(format_args!(r#" id="{scope}-scene-group-{index}-{id}""#))?;
        }
        if let Some(effects) = group.effects {
            self.group_effect_attributes(clip_id, effects)?;
        }
        let allow_markers = group.effects.is_none_or(|effects| effects.clip.is_none())
            && edge_layers.as_ref().is_none_or(|paths| {
                paths
                    .as_slice()
                    .get(..group.items.len())
                    .is_some_and(|rows| rows.iter().all(|row| row.is_empty()))
            });
        let attributes = GroupAttributes::collect(group.items, self.meter, allow_markers)?;
        self.inherited_attributes(&attributes)?;
        self.write_str(">")?;
        for (item_index, item) in group.items.iter().enumerate() {
            self.elements(1)?;
            let layers = if let Some(paths) = edge_layers.as_mut() {
                *paths
                    .next()
                    .ok_or_else(|| invalid("missing edge layer row"))?
            } else {
                &[]
            };
            match *item {
                SceneItem::Rect(rect) | SceneItem::ViewportRect { rect, .. } => {
                    self.rect(rect, &attributes)?
                }
                SceneItem::Circle(circle) => self.circle(circle, &attributes)?,
                SceneItem::Ellipse(ellipse) => self.ellipse(ellipse, &attributes)?,
                SceneItem::Polygon(polygon) => self.polygon(polygon, &attributes)?,
                SceneItem::Path(path) | SceneItem::ViewportPath { path, .. } => {
                    self.path(path, None, false, &attributes)?;
                    self.edge_overlays(path, None, false, clips, layers, &attributes)?;
                    continue;
                }
                SceneItem::WindowedPath { path, window } => {
                    let id = WindowRef {
                        group: index,
                        item: item_index,
                        has_mask: !window.circle_cutouts.is_empty(),
                    };
                    self.windowed_path(path, window, id)?;
                    self.edge_overlays(
                        path,
                        Some(id),
                        window.separate_markers,
                        clips,
                        layers,
                        &attributes,
                    )?;
                    continue;
                }
                SceneItem::Text(text) => self.text(text, &attributes)?,
                #[cfg(feature = "lean-text-layout")]
                SceneItem::TextWithFontStack { text, font_family } => {
                    with_scene_font_stack(text, font_family, self.meter, |text| {
                        self.text(text, &attributes)
                    })?;
                }
                SceneItem::TextRuns(text) => self.text_runs(text, &attributes)?,
            }
            if !layers.is_empty() {
                return Err(invalid("edge layers require a path"));
            }
        }
        self.write_str("</g>")
    }

    fn inherited_attributes(&mut self, attributes: &GroupAttributes<'_>) -> Result<()> {
        match attributes.fill.shared() {
            Some(Some(fill)) => self.color_rgb("fill", checked_color(fill)?)?,
            Some(None) => self.write_str(r#" fill="none""#)?,
            None => {}
        }
        if let Some(stroke) = attributes.stroke.shared().flatten() {
            self.color_rgb("stroke", checked_color(stroke)?)?;
        }
        if let Some(width) = attributes.width.shared() {
            nonnegative(width)?;
            let width = canonical_number(width);
            self.emit(format_args!(r#" stroke-width="{width}""#))?;
        }
        if let Some(families) = attributes.families.shared() {
            self.font_families(families)?;
        }
        if let Some(size) = attributes.size.shared() {
            let size = positive(size)?;
            self.emit(format_args!(r#" font-size="{size}px""#))?;
        }
        if let Some(style) = attributes.style.shared() {
            let style = style.id();
            self.emit(format_args!(r#" font-style="{style}""#))?;
        }
        if let Some(weight) = attributes.weight() {
            self.font_weight(weight)?;
        }
        if let Some(anchor) = attributes.anchor.shared() {
            let anchor = text_anchor_attribute(anchor);
            self.emit(format_args!(r#" text-anchor="{anchor}""#))?;
        }
        self.markers(attributes.markers, [None; 2])
    }

    fn group_clip(&mut self, index: usize, clip: SceneBox) -> Result<usize> {
        validate_box(clip)?;
        let [left, top, width, height] =
            [clip.x, clip.y, clip.width, clip.height].map(normalize_zero);
        let key = [left, top, width, height].map(f64::to_bits);
        if let Some(&existing) = self.group_clips.get(&key) {
            self.meter.charge_emit_work(1)?;
            return Ok(existing);
        }
        let scope = self.scope;
        self.elements(3)?;
        self.group_clips.insert(key, index);
        self.emit(format_args!(
            r#"<defs><clipPath id="{scope}-scene-group-clip-{index}" clipPathUnits="userSpaceOnUse"><rect x="{left}" y="{top}" width="{width}" height="{height}"/></clipPath></defs>"#
        ))?;
        Ok(index)
    }

    fn surface_clip(&mut self, index: usize, clip: SceneSurfaceClip) -> Result<()> {
        validate_box(clip.bounds)?;
        nonnegative(clip.radius)?;
        let bounds = RectAttributes(clip.bounds);
        let radius = canonical_number(clip.radius);
        let scope = self.scope;
        self.elements(2)?;
        self.emit(format_args!(
            r#"<clipPath id="{scope}-scene-surface-{index}" clipPathUnits="userSpaceOnUse"><rect {bounds} rx="{radius}"/></clipPath>"#
        ))
    }

    fn group_effect_attributes(
        &mut self,
        clip_id: Option<usize>,
        effects: &SceneGroupEffects,
    ) -> Result<()> {
        if let Some(transform) = effects.transform {
            let [scale_x, skew_y, skew_x, scale_y, offset_x, offset_y] =
                group_transform_values(transform)?.map(normalize_zero);
            self.emit(format_args!(
                r#" transform="matrix({scale_x} {skew_y} {skew_x} {scale_y} {offset_x} {offset_y})""#
            ))?;
        }
        if let Some(opacity) = effects.opacity {
            validate_group_opacity(opacity)?;
            let opacity = normalize_zero(opacity);
            self.emit(format_args!(r#" opacity="{opacity}""#))?;
        }
        if let Some(clip_id) = clip_id {
            let scope = self.scope;
            self.emit(format_args!(
                r##" clip-path="url(#{scope}-scene-group-clip-{clip_id})""##
            ))?;
        }
        Ok(())
    }

    fn rect(&mut self, rect: SceneRect, attributes: &GroupAttributes<'_>) -> Result<()> {
        validate_box(rect.bounds)?;
        nonnegative(rect.radius)?;
        let SceneBox {
            x,
            y,
            width,
            height,
        } = rect.bounds;
        self.number_attributes(
            "<rect ",
            &[
                (r#"x=""#, canonical_number(x)),
                (r#"" y=""#, canonical_number(y)),
                (r#"" width=""#, canonical_number(width)),
                (r#"" height=""#, canonical_number(height)),
            ],
        )?;
        if rect.radius > 0.0 {
            let radius = canonical_number(rect.radius);
            self.emit(format_args!(r#" rx="{radius}" ry="{radius}""#))?;
        }
        self.paint(rect.paint, attributes)?;
        self.write_str("/>")
    }

    fn circle(&mut self, circle: SceneCircle, attributes: &GroupAttributes<'_>) -> Result<()> {
        let [cx, cy] = point(circle.center)?;
        let radius = positive(circle.radius)?;
        self.emit(format_args!(r#"<circle cx="{cx}" cy="{cy}" r="{radius}""#))?;
        self.paint(circle.paint, attributes)?;
        self.write_str("/>")
    }

    fn ellipse(&mut self, ellipse: SceneEllipse, attributes: &GroupAttributes<'_>) -> Result<()> {
        let [cx, cy] = point(ellipse.center)?;
        let [rx, ry] = positive_size(ellipse.radii[0], ellipse.radii[1])?;
        self.emit(format_args!(
            r#"<ellipse cx="{cx}" cy="{cy}" rx="{rx}" ry="{ry}""#
        ))?;
        self.paint(ellipse.paint, attributes)?;
        self.write_str("/>")
    }

    fn polygon(
        &mut self,
        polygon: ScenePolygon<'_>,
        attributes: &GroupAttributes<'_>,
    ) -> Result<()> {
        self.meter.charge_emit_work(polygon.points.len())?;
        if polygon.points.len() < 3 {
            return Err(invalid("polygon needs at least three points"));
        }
        self.write_str(r#"<polygon points=""#)?;
        let [dx, dy] = polygon.offset;
        for (index, &[point_x, point_y]) in polygon.points.iter().enumerate() {
            if index.is_multiple_of(64) {
                self.out.observe_operation()?;
            }
            let [translated_x, translated_y] = point([point_x + dx, point_y + dy])?;
            let separator = if index == 0 { "" } else { " " };
            self.emit(format_args!("{separator}{translated_x},{translated_y}"))?;
        }
        self.write_str(r#"""#)?;
        self.paint(polygon.paint, attributes)?;
        self.write_str("/>")
    }

    fn path(
        &mut self,
        path: ScenePath<'_>,
        window_id: Option<WindowRef>,
        marker_carrier: bool,
        attributes: &GroupAttributes<'_>,
    ) -> Result<()> {
        self.path_open(path.commands)?;
        if marker_carrier {
            self.emit(format_args!(
                r#" fill="none" stroke="none" aria-hidden="true""#
            ))?;
            if let Some(stroke) = path.paint.stroke {
                let width = canonical_number(stroke.width);
                self.emit(format_args!(r#" stroke-width="{width}""#))?;
            }
        } else {
            self.paint(path.paint, attributes)?;
            if path.paint.stroke.is_none()
                && (path.start_marker.is_some() || path.end_marker.is_some())
                && attributes.width.shared().is_some_and(|width| width != 1.0)
            {
                // Even a stroke-free path can scale its markers by stroke width.
                self.write_str(r#" stroke-width="1""#)?;
            }
        }
        self.markers([path.start_marker, path.end_marker], attributes.markers)?;
        if let Some(WindowRef {
            group,
            item,
            has_mask,
        }) = window_id
        {
            let scope = self.scope;
            self.emit(format_args!(
                r##" clip-path="url(#{scope}-scene-window-{group}-{item})""##
            ))?;
            if has_mask {
                self.emit(format_args!(
                    r##" mask="url(#{scope}-scene-circles-{group}-{item})""##
                ))?;
            }
        }
        self.write_str("/>")?;
        if self.inline_markers {
            self.inline_path_markers(path, attributes)?;
        }
        Ok(())
    }

    /// Paints a path's markers as explicit geometry, replicating SVG marker placement:
    /// the marker's reference point lands on the vertex, its x-axis follows the path
    /// tangent (or the authored angle), and strokeWidth units scale by the referencing
    /// stroke width. Path-level refs win over inherited ones, as attribute inheritance
    /// would resolve them.
    fn inline_path_markers(
        &mut self,
        path: ScenePath<'_>,
        attributes: &GroupAttributes<'_>,
    ) -> Result<()> {
        let stroke_width = path.paint.stroke.map(|stroke| stroke.width).unwrap_or(1.0);
        for (start, reference) in [
            (true, path.start_marker.or(attributes.markers[0])),
            (false, path.end_marker.or(attributes.markers[1])),
        ] {
            let Some(SceneMarkerRef(index)) = reference else {
                continue;
            };
            let tangent = if start {
                path_start_tangent(path.commands)
            } else {
                path_end_tangent(path.commands)
            };
            let Some((vertex, angle)) = tangent else {
                continue;
            };
            self.inline_marker(index, vertex, angle, start, stroke_width)?;
        }
        Ok(())
    }

    fn inline_marker(
        &mut self,
        index: usize,
        vertex: [f64; 2],
        angle: f64,
        start: bool,
        stroke_width: f64,
    ) -> Result<()> {
        if index >= self.marker_count {
            return Err(invalid("path refers to an absent marker"));
        }
        let Some(def) = self.retained_markers.get(index).cloned() else {
            return Err(invalid("path refers to an absent marker"));
        };
        if def.parts.is_empty() {
            return Err(invalid("path refers to an absent marker"));
        }
        let base = match def.units {
            SceneMarkerUnits::UserSpaceOnUse => 1.0,
            SceneMarkerUnits::StrokeWidth => stroke_width,
        };
        // Markers scale their view box to markerWidth/markerHeight with a uniform
        // "meet" fit; the marker geometry itself is already in that box.
        let scale = match def.view_box {
            Some(view_box) if view_box.width > 0.0 && view_box.height > 0.0 => {
                base * (def.width / view_box.width).min(def.height / view_box.height)
            }
            _ => base,
        };
        let theta = match def.orient {
            SceneMarkerOrient::Auto => angle,
            SceneMarkerOrient::AutoStartReverse => {
                if start {
                    angle + std::f64::consts::PI
                } else {
                    angle
                }
            }
            SceneMarkerOrient::Angle(degrees) => degrees.to_radians(),
        };
        let (sin, cos) = theta.sin_cos();
        let map = |point: [f64; 2]| {
            let dx = (point[0] - def.reference[0]) * scale;
            let dy = (point[1] - def.reference[1]) * scale;
            [
                vertex[0] + cos * dx - sin * dy,
                vertex[1] + sin * dx + cos * dy,
            ]
        };
        self.elements(def.parts.len())?;
        for (commands, paint) in &def.parts {
            let mut paint = *paint;
            let transformed: Vec<ScenePathCommand> = commands
                .iter()
                .map(|command| match *command {
                    ScenePathCommand::MoveTo(point) => ScenePathCommand::MoveTo(map(point)),
                    ScenePathCommand::LineTo(point) => ScenePathCommand::LineTo(map(point)),
                    ScenePathCommand::QuadTo { control, end } => ScenePathCommand::QuadTo {
                        control: map(control),
                        end: map(end),
                    },
                    ScenePathCommand::CubicTo {
                        control1,
                        control2,
                        end,
                    } => ScenePathCommand::CubicTo {
                        control1: map(control1),
                        control2: map(control2),
                        end: map(end),
                    },
                    ScenePathCommand::ArcTo {
                        radii,
                        x_axis_rotation_deg,
                        large_arc,
                        clockwise,
                        end,
                    } => ScenePathCommand::ArcTo {
                        radii: [radii[0] * scale, radii[1] * scale],
                        x_axis_rotation_deg: x_axis_rotation_deg + theta.to_degrees(),
                        large_arc,
                        clockwise,
                        end: map(end),
                    },
                    ScenePathCommand::Close => ScenePathCommand::Close,
                })
                .collect();
            self.path_open(&transformed)?;
            if def.round_stroke
                && let Some(stroke) = &mut paint.stroke
            {
                stroke.line_cap = SceneLineCap::Round;
                stroke.line_join = SceneLineJoin::Round;
            }
            self.paint(paint, &GroupAttributes::default())?;
            if def.round_stroke && paint.stroke.is_none() {
                self.emit(format_args!(
                    r#" stroke-linecap="round" stroke-linejoin="round""#
                ))?;
            }
            self.write_str("/>")?;
        }
        Ok(())
    }

    fn markers(
        &mut self,
        markers: [Option<SceneMarkerRef>; 2],
        inherited: [Option<SceneMarkerRef>; 2],
    ) -> Result<()> {
        // Inline mode paints markers as their own paths instead of attributes.
        if self.inline_markers {
            return Ok(());
        }
        let scope = self.scope;
        for ((attribute, reference), inherited) in ["marker-start", "marker-end"]
            .into_iter()
            .zip(markers)
            .zip(inherited)
        {
            if reference != inherited
                && let Some(SceneMarkerRef(index)) = reference
            {
                if index >= self.marker_count {
                    return Err(invalid("path refers to an absent marker"));
                }
                self.emit(format_args!(
                    r##" {attribute}="url(#{scope}-scene-marker-{index})""##
                ))?;
            }
        }
        Ok(())
    }

    fn windowed_path(
        &mut self,
        path: ScenePath<'_>,
        window: SceneClipWindow<'_>,
        id: WindowRef,
    ) -> Result<()> {
        let WindowRef {
            group,
            item,
            has_mask,
        } = id;
        let scope = self.scope;
        self.elements(3 + usize::from(window.separate_markers))?;
        self.meter
            .charge_emit_work(window.cutouts.len().saturating_mul(5).saturating_add(5))?;
        crate::svg_output::cutout::write_defs(
            &mut self.out,
            format_args!("{scope}-scene-window-{group}-{item}"),
            window.frame,
            0.0,
            window.cutouts,
            self.meter,
        )?;
        if has_mask {
            let frame = crate::svg_output::cutout::clip_frame(window.frame, 0.0, window.cutouts)?;
            let frame = RectAttributes(SceneBox {
                x: frame.x0,
                y: frame.y0,
                width: frame.width(),
                height: frame.height(),
            });
            self.elements(3_usize.saturating_add(window.circle_cutouts.len()))?;
            self.emit(format_args!(
                r#"<defs><mask id="{scope}-scene-circles-{group}-{item}" maskUnits="userSpaceOnUse" {frame}><rect {frame} fill="white"/>"#
            ))?;
            for circle in window.circle_cutouts {
                self.meter.charge_emit_work(1)?;
                let [cx, cy] = point(circle.center)?;
                let radius = positive(circle.radius)?;
                self.emit(format_args!(
                    r#"<circle cx="{cx}" cy="{cy}" r="{radius}" fill="black"/>"#
                ))?;
            }
            self.write_str("</mask></defs>")?;
        }
        self.path_with_window(
            path,
            Some(id),
            window.separate_markers,
            &GroupAttributes::default(),
        )
    }

    fn path_with_window(
        &mut self,
        mut path: ScenePath<'_>,
        id: Option<WindowRef>,
        separate_markers: bool,
        attributes: &GroupAttributes<'_>,
    ) -> Result<()> {
        let carrier = separate_markers.then_some(path);
        if carrier.is_some() {
            path.start_marker = None;
            path.end_marker = None;
        }
        self.path(path, id, false, attributes)?;
        if let Some(carrier) = carrier {
            self.path(carrier, None, true, attributes)?;
        }
        Ok(())
    }

    fn edge_overlays(
        &mut self,
        path: ScenePath<'_>,
        id: Option<WindowRef>,
        separate_markers: bool,
        clips: &[Option<SceneSurfaceClip>],
        layers: &[SceneEdgeLayer],
        attributes: &GroupAttributes<'_>,
    ) -> Result<()> {
        let scope = self.scope;
        for layer in layers {
            let clip = layer.clip;
            if clips.get(clip).is_none_or(Option::is_none) {
                return Err(invalid("edge layer refers to an absent surface clip"));
            }
            let mut path = path;
            let Some(stroke) = &mut path.paint.stroke else {
                return Err(invalid("edge layers require a stroke"));
            };
            stroke.color = layer.color;
            path.start_marker = layer.start_marker;
            path.end_marker = layer.end_marker;
            self.elements(2 + usize::from(separate_markers))?;
            self.emit(format_args!(
                r##"<g aria-hidden="true" pointer-events="none" clip-path="url(#{scope}-scene-surface-{clip})">"##
            ))?;
            self.path_with_window(path, id, separate_markers, attributes)?;
            self.write_str("</g>")?;
        }
        Ok(())
    }

    fn marker(&mut self, index: usize, marker: SceneMarker<'_>) -> Result<()> {
        self.elements(2_usize.saturating_add(marker.extra_parts.len()))?;
        if self.inline_markers {
            if index >= self.marker_count {
                return Err(invalid("marker definition beyond the scene table"));
            }
            if self.retained_markers.len() <= index {
                self.retained_markers
                    .resize_with(index + 1, || InlineMarkerDef {
                        parts: Vec::new(),
                        view_box: None,
                        reference: [0.0; 2],
                        width: 0.0,
                        height: 0.0,
                        units: SceneMarkerUnits::UserSpaceOnUse,
                        orient: SceneMarkerOrient::Auto,
                        round_stroke: false,
                    });
            }
            self.retained_markers[index] = InlineMarkerDef::retain(&marker);
            return Ok(());
        }
        let scope = self.scope;
        let [width, height] = positive_size(marker.width, marker.height)?;
        let [reference_x, reference_y] = point(marker.reference)?;
        let units = match marker.units {
            SceneMarkerUnits::UserSpaceOnUse => "userSpaceOnUse",
            SceneMarkerUnits::StrokeWidth => "strokeWidth",
        };
        self.emit(format_args!(
            r#"<marker id="{scope}-scene-marker-{index}" markerWidth="{width}" markerHeight="{height}" refX="{reference_x}" refY="{reference_y}" markerUnits="{units}""#
        ))?;
        match marker.orient {
            SceneMarkerOrient::Auto => self.write_str(r#" orient="auto""#)?,
            SceneMarkerOrient::AutoStartReverse => {
                self.write_str(r#" orient="auto-start-reverse""#)?;
            }
            SceneMarkerOrient::Angle(degrees) => {
                let degrees = finite(degrees)?;
                self.emit(format_args!(r#" orient="{degrees}""#))?;
            }
        }
        if let Some(view_box) = marker.view_box {
            let view_box = ViewBox::new(view_box)?;
            self.emit(format_args!(r#" viewBox="{view_box}""#))?;
        }
        if marker.overflow_visible.unwrap_or(marker.round_stroke) {
            self.write_str(r#" overflow="visible""#)?;
        }
        self.write_str(">")?;
        for (commands, mut paint) in std::iter::once((marker.commands, marker.paint)).chain(
            marker
                .extra_parts
                .iter()
                .map(|part| (part.commands, part.paint)),
        ) {
            self.path_open(commands)?;
            if marker.round_stroke
                && let Some(stroke) = &mut paint.stroke
            {
                stroke.line_cap = SceneLineCap::Round;
                stroke.line_join = SceneLineJoin::Round;
            }
            self.paint(paint, &GroupAttributes::default())?;
            if marker.round_stroke && paint.stroke.is_none() {
                self.emit(format_args!(
                    r#" stroke-linecap="round" stroke-linejoin="round""#
                ))?;
            }
            self.write_str("/>")?;
        }
        self.write_str("</marker>")
    }

    fn path_open(&mut self, commands: &[ScenePathCommand]) -> Result<()> {
        self.meter.charge_emit_work(commands.len())?;
        if !matches!(commands.first(), Some(ScenePathCommand::MoveTo(_))) {
            return Err(invalid("path must start with MoveTo"));
        }
        self.write_str(r#"<path d=""#)?;
        let mut pen = [0.0; 2];
        let mut subpath = pen;
        for (index, command) in commands.iter().enumerate() {
            if index.is_multiple_of(64) {
                self.out.observe_operation()?;
            }
            match *command {
                ScenePathCommand::MoveTo(position) => {
                    let [x, y] = point(position)?;
                    self.path_operands("M", &[x, y])?;
                    subpath = position;
                    pen = position;
                }
                ScenePathCommand::LineTo(position) => {
                    let [x, y] = point(position)?;
                    if position[1] == pen[1] {
                        self.path_operands("H", &[x])?;
                    } else if position[0] == pen[0] {
                        self.path_operands("V", &[y])?;
                    } else {
                        self.path_operands("L", &[x, y])?;
                    }
                    pen = position;
                }
                ScenePathCommand::QuadTo { control, end } => {
                    let [cx, cy] = point(control)?;
                    let [end_x, end_y] = point(end)?;
                    self.path_operands("Q", &[cx, cy, end_x, end_y])?;
                    pen = end;
                }
                ScenePathCommand::CubicTo {
                    control1,
                    control2,
                    end,
                } => {
                    let [x1, y1] = point(control1)?;
                    let [x2, y2] = point(control2)?;
                    let [x, y] = point(end)?;
                    self.path_operands("C", &[x1, y1, x2, y2, x, y])?;
                    pen = end;
                }
                ScenePathCommand::ArcTo {
                    radii: [rx, ry],
                    x_axis_rotation_deg,
                    large_arc,
                    clockwise,
                    end,
                } => {
                    nonnegative(rx)?;
                    nonnegative(ry)?;
                    let [rx, ry] = [rx, ry].map(canonical_number);
                    let rotation = PathOperand(finite(x_axis_rotation_deg)?);
                    let [end_x, end_y] = point(end)?.map(PathOperand);
                    let [large_arc, sweep] = [large_arc, clockwise].map(u8::from);
                    self.emit(format_args!(
                        "A{rx} {ry}{rotation} {large_arc} {sweep}{end_x}{end_y}"
                    ))?;
                    pen = end;
                }
                ScenePathCommand::Close => {
                    self.write_str("Z")?;
                    pen = subpath;
                }
            }
        }
        self.write_str(r#"""#)
    }

    fn paint(&mut self, paint: ScenePaint, attributes: &GroupAttributes<'_>) -> Result<()> {
        self.fill(paint.fill, attributes.fill.shared())?;
        if let Some(stroke) = paint.stroke {
            nonnegative(stroke.width)?;
            self.inherited_color("stroke", stroke.color, attributes.stroke.shared().flatten())?;
            if attributes.width.shared() != Some(stroke.width) {
                let width = canonical_number(stroke.width);
                self.emit(format_args!(r#" stroke-width="{width}""#))?;
            }
            if let Some([on, off]) = stroke.dash {
                nonnegative(on)?;
                nonnegative(off)?;
                let [on, off] = [on, off].map(canonical_number);
                self.emit(format_args!(r#" stroke-dasharray="{on} {off}""#))?;
            }
            if let Some(cap) = match stroke.line_cap {
                SceneLineCap::Butt => None,
                SceneLineCap::Round => Some(r#" stroke-linecap="round""#),
                SceneLineCap::Square => Some(r#" stroke-linecap="square""#),
            } {
                self.write_str(cap)?;
            }
            if let Some(join) = match stroke.line_join {
                SceneLineJoin::Miter => None,
                SceneLineJoin::Round => Some(r#" stroke-linejoin="round""#),
                SceneLineJoin::Bevel => Some(r#" stroke-linejoin="bevel""#),
            } {
                self.write_str(join)?;
            }
        } else if attributes.stroke.shared().flatten().is_some() {
            self.write_str(r#" stroke="none""#)?;
        }
        Ok(())
    }

    fn fill(
        &mut self,
        fill: Option<SceneColor>,
        inherited: Option<Option<SceneColor>>,
    ) -> Result<()> {
        if let Some(fill) = fill {
            self.inherited_color("fill", fill, inherited.flatten())
        } else if inherited != Some(None) {
            self.write_str(r#" fill="none""#)
        } else {
            Ok(())
        }
    }

    fn inherited_color(
        &mut self,
        attribute: &'static str,
        color: SceneColor,
        inherited: Option<SceneColor>,
    ) -> Result<()> {
        let color = checked_color(color)?;
        if inherited.is_none_or(|inherited| {
            [color.red, color.green, color.blue] != [inherited.red, inherited.green, inherited.blue]
        }) {
            self.color_rgb(attribute, color)?;
        }
        self.color_opacity(attribute, color)
    }

    fn color(&mut self, attribute: &'static str, color: SceneColor) -> Result<()> {
        self.color_rgb(attribute, color)?;
        self.color_opacity(attribute, color)
    }

    fn color_rgb(&mut self, attribute: &'static str, color: SceneColor) -> Result<()> {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let rgb = [color.red, color.green, color.blue];
        if rgb.iter().all(|channel| channel.fract() == 0.0) {
            let [red, green, blue] = rgb.map(|channel| channel as u8);
            let hex = [
                b'#',
                HEX[(red >> 4) as usize],
                HEX[(red & 0x0f) as usize],
                HEX[(green >> 4) as usize],
                HEX[(green & 0x0f) as usize],
                HEX[(blue >> 4) as usize],
                HEX[(blue & 0x0f) as usize],
            ];
            let hex = std::str::from_utf8(&hex).expect("hex color is valid UTF-8");
            self.write_str(" ")?;
            self.write_str(attribute)?;
            self.write_str(r#"=""#)?;
            self.write_str(hex)?;
            self.write_str(r#"""#)?;
        } else {
            let [red, green, blue] = rgb.map(canonical_number);
            self.emit(format_args!(r#" {attribute}="rgb({red},{green},{blue})""#))?;
        }
        Ok(())
    }

    fn color_opacity(&mut self, attribute: &'static str, color: SceneColor) -> Result<()> {
        if color.alpha != 1.0 {
            let alpha = canonical_number(color.alpha);
            self.emit(format_args!(r#" {attribute}-opacity="{alpha}""#))?;
        }
        Ok(())
    }

    fn text(&mut self, text: SceneText<'_>, attributes: &GroupAttributes<'_>) -> Result<()> {
        // Bake the line offset into the absolute y: renderers without dy-on-text and
        // dominant-baseline support (androidsvg, SVGView) would anchor the text one offset high.
        let [x, y] = text.position;
        let position = TextPosition(Some(point([x, y + text.dy])?));
        self.open_text(
            position,
            text.anchor,
            text.baseline,
            text.style,
            None,
            attributes,
        )?;
        self.text_content(text.text)?;
        self.write_str("</text>")
    }

    fn text_runs(
        &mut self,
        text: SceneTextRuns<'_>,
        attributes: &GroupAttributes<'_>,
    ) -> Result<()> {
        if text.runs.is_empty() {
            return Err(invalid("missing text runs"));
        }
        // Anchor the parent at the first run's absolute position: conformant renderers use
        // each tspan's own x/y, but renderers that drop positionless <text> (SVGView) keep
        // the runs visible.
        let anchor = text.runs[0].position;
        if text.runs.len() == 1 {
            self.open_text(
                TextPosition(Some(point([anchor[0], anchor[1] + text.runs[0].dy])?)),
                text.anchor,
                text.baseline,
                text.style,
                text.text_length,
                attributes,
            )?;
            for run in text.runs {
                self.elements(1)?;
                let [left, top] = point([run.position[0], run.position[1] + run.dy])?;
                self.emit(format_args!(r#"<tspan x="{left}" y="{top}">"#))?;
                self.text_content(run.text)?;
                self.write_str("</tspan>")?;
            }
            return self.write_str("</text>");
        }
        // Renderers that ignore <tspan> position attributes (SVGView) would stack every run
        // at the parent's position, so multi-run text splits into one anchored <text> per
        // run. Every run carries an absolute position and the group shares one style, so
        // conformant renderers produce identical output; textLength stays on the first
        // chunk, as it is on the parent today.
        for (index, run) in text.runs.iter().enumerate() {
            self.elements(1)?;
            self.open_text(
                TextPosition(Some(point([run.position[0], run.position[1] + run.dy])?)),
                text.anchor,
                text.baseline,
                text.style,
                text.text_length.filter(|_| index == 0),
                attributes,
            )?;
            self.text_content(run.text)?;
            self.write_str("</text>")?;
        }
        Ok(())
    }

    fn open_text(
        &mut self,
        position: TextPosition,
        anchor: SceneTextAnchor,
        baseline: SceneTextBaseline,
        text_style: SceneTextStyle<'_>,
        text_length: Option<f64>,
        attributes: &GroupAttributes<'_>,
    ) -> Result<()> {
        let size = positive(text_style.size)?;
        let text_length = text_length.map(positive).transpose()?;
        // Alphabetic is the SVG default baseline: omitting both attributes renders identically
        // in conformant renderers and gives non-conformant ones nothing to misinterpret.
        let baseline_attributes = match baseline {
            SceneTextBaseline::Alphabetic => "",
            SceneTextBaseline::Central => {
                r#" dominant-baseline="central" alignment-baseline="central""#
            }
            SceneTextBaseline::Middle => {
                r#" dominant-baseline="middle" alignment-baseline="middle""#
            }
        };
        if let Some([left, top]) = position.0 {
            self.number_attributes("<text", &[(r#" x=""#, left), (r#"" y=""#, top)])?;
        } else {
            self.write_str("<text")?;
        }
        if attributes.anchor.shared() != Some(anchor) {
            let anchor = text_anchor_attribute(anchor);
            self.emit(format_args!(r#" text-anchor="{anchor}""#))?;
        }
        self.write_str(baseline_attributes)?;
        if attributes.families.shared() != Some(text_style.families) {
            self.font_families(text_style.families)?;
        }
        if attributes.size.shared() != Some(text_style.size) {
            self.emit(format_args!(r#" font-size="{size}px""#))?;
        }
        if attributes.style.shared() != Some(text_style.style) {
            let style = text_style.style.id();
            self.emit(format_args!(r#" font-style="{style}""#))?;
        }
        if let Some(weight) = text_style.weight
            && attributes.weight() != Some(weight)
        {
            self.font_weight(weight)?;
        }
        if let Some(length) = text_length {
            self.emit(format_args!(
                r#" textLength="{length}" lengthAdjust="spacingAndGlyphs""#
            ))?;
        }
        self.paint(
            ScenePaint {
                fill: Some(text_style.fill),
                stroke: None,
            },
            attributes,
        )?;
        self.write_str(">")
    }

    fn font_families(&mut self, families: &[SceneFontFamily<'_>]) -> Result<()> {
        self.write_str(r#" font-family=""#)?;
        let families = cached_font_families_attr(&mut self.cached_font_families, families)?;
        if self.out.write_str(families).is_err() {
            return Err(self.output_error());
        }
        self.write_str(r#"""#)
    }

    fn font_weight(&mut self, weight: u16) -> Result<()> {
        if !(1..=1000).contains(&weight) {
            return Err(invalid("invalid resolved font weight"));
        }
        self.emit(format_args!(r#" font-weight="{weight}""#))
    }
}

fn cached_font_families_attr<'c>(
    cache: &'c mut Option<CachedFontFamilies>,
    families: &[SceneFontFamily<'_>],
) -> Result<&'c str> {
    let hit = cache
        .as_ref()
        .is_some_and(|cached| cached.matches(families));
    if !hit {
        validate_font_families(families)?;
        let validated = FontFamilies(families);
        let mut escaped_attr = String::new();
        write!(&mut escaped_attr, "{}", escape_attr_display(validated))
            .map_err(|_| invalid("formatting font stack failed"))?;
        *cache = Some(CachedFontFamilies {
            families: families
                .iter()
                .copied()
                .map(CachedFontFamily::from_scene)
                .collect(),
            escaped_attr,
        });
    }
    Ok(cache
        .as_ref()
        .expect("font family cache populated")
        .escaped_attr
        .as_str())
}

/// The angle of the segment from one point to another, or None when they coincide.
fn segment_angle(from: [f64; 2], to: [f64; 2]) -> Option<f64> {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    (dx * dx + dy * dy >= 1e-8).then(|| dy.atan2(dx))
}

/// The tangent angle of an arc at its `from` endpoint, in the direction of travel.
/// Endpoint-to-center parametrization per the SVG arc implementation notes.
#[allow(clippy::too_many_arguments)]
fn arc_tangent(
    from: [f64; 2],
    end: [f64; 2],
    radii: [f64; 2],
    x_axis_rotation_deg: f64,
    large_arc: bool,
    clockwise: bool,
    at_end: bool,
) -> Option<f64> {
    let [mut rx, mut ry] = radii;
    if rx <= 0.0 || ry <= 0.0 || (from == end) {
        return None;
    }
    let phi = x_axis_rotation_deg.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();
    let half = [(from[0] - end[0]) / 2.0, (from[1] - end[1]) / 2.0];
    let x1 = cos_phi * half[0] + sin_phi * half[1];
    let y1 = -sin_phi * half[0] + cos_phi * half[1];
    let lambda = x1 * x1 / (rx * rx) + y1 * y1 / (ry * ry);
    if lambda > 1.0 {
        let grow = lambda.sqrt();
        rx *= grow;
        ry *= grow;
    }
    let span = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let base = ry * ry * x1 * x1 + rx * rx * y1 * y1;
    if base <= 0.0 {
        return None;
    }
    let factor = if large_arc == clockwise { -1.0 } else { 1.0 } * (span.max(0.0) / base).sqrt();
    let cx1 = factor * rx * y1 / ry;
    let cy1 = -factor * ry * x1 / rx;
    let center = [
        cos_phi * cx1 - sin_phi * cy1 + (from[0] + end[0]) / 2.0,
        sin_phi * cx1 + cos_phi * cy1 + (from[1] + end[1]) / 2.0,
    ];
    let point = if at_end { end } else { from };
    let local = [
        cos_phi * (point[0] - center[0]) + sin_phi * (point[1] - center[1]),
        -sin_phi * (point[0] - center[0]) + cos_phi * (point[1] - center[1]),
    ];
    let theta = (local[1] / ry).atan2(local[0] / rx);
    // d/dθ of the rotated ellipse point, then flipped for counter-clockwise travel.
    let (sin_t, cos_t) = theta.sin_cos();
    let sign = if clockwise { 1.0 } else { -1.0 };
    let tangent = [
        sign * (-rx * sin_t * cos_phi - ry * cos_t * sin_phi),
        sign * (-rx * sin_t * sin_phi + ry * cos_t * cos_phi),
    ];
    Some(tangent[1].atan2(tangent[0]))
}

/// The vertex and tangent angle at the path's end, for end-marker orientation.
fn path_end_tangent(commands: &[ScenePathCommand]) -> Option<([f64; 2], f64)> {
    let mut position = None;
    let mut direction = None;
    for command in commands {
        match *command {
            ScenePathCommand::MoveTo(point) => position = Some(point),
            ScenePathCommand::LineTo(point) => {
                if let Some(previous) = position {
                    direction = segment_angle(previous, point).or(direction);
                }
                position = Some(point);
            }
            ScenePathCommand::QuadTo { control, end } => {
                if let Some(previous) = position {
                    direction = segment_angle(control, end)
                        .or_else(|| segment_angle(previous, end))
                        .or(direction);
                }
                position = Some(end);
            }
            ScenePathCommand::CubicTo {
                control1,
                control2,
                end,
            } => {
                if let Some(previous) = position {
                    direction = segment_angle(control2, end)
                        .or_else(|| segment_angle(control1, end))
                        .or_else(|| segment_angle(previous, end))
                        .or(direction);
                }
                position = Some(end);
            }
            ScenePathCommand::ArcTo {
                radii,
                x_axis_rotation_deg,
                large_arc,
                clockwise,
                end,
            } => {
                if let Some(previous) = position {
                    direction = arc_tangent(
                        previous,
                        end,
                        radii,
                        x_axis_rotation_deg,
                        large_arc,
                        clockwise,
                        true,
                    )
                    .or_else(|| segment_angle(previous, end))
                    .or(direction);
                }
                position = Some(end);
            }
            ScenePathCommand::Close => {}
        }
    }
    Some((position?, direction?))
}

/// The vertex and tangent angle at the path's start, in the direction of travel into
/// the path, for start-marker orientation.
fn path_start_tangent(commands: &[ScenePathCommand]) -> Option<([f64; 2], f64)> {
    let Some(&ScenePathCommand::MoveTo(start)) = commands.first() else {
        return None;
    };
    let angle = match commands.get(1) {
        Some(ScenePathCommand::LineTo(point)) => segment_angle(start, *point),
        Some(ScenePathCommand::QuadTo { control, end }) => {
            segment_angle(start, *control).or_else(|| segment_angle(start, *end))
        }
        Some(ScenePathCommand::CubicTo { control1, end, .. }) => {
            segment_angle(start, *control1).or_else(|| segment_angle(start, *end))
        }
        Some(ScenePathCommand::ArcTo {
            radii,
            x_axis_rotation_deg,
            large_arc,
            clockwise,
            end,
        }) => arc_tangent(
            start,
            *end,
            *radii,
            *x_axis_rotation_deg,
            *large_arc,
            *clockwise,
            false,
        )
        .or_else(|| segment_angle(start, *end)),
        _ => None,
    };
    angle.map(|angle| (start, angle))
}

struct TextPosition(Option<[CanonicalNumber; 2]>);

struct ViewBox([CanonicalNumber; 4]);

impl ViewBox {
    fn new(bounds: SceneBox) -> Result<Self> {
        validate_box(bounds)?;
        let [width, height] = positive_size(bounds.width, bounds.height)?;
        Ok(Self([finite(bounds.x)?, finite(bounds.y)?, width, height]))
    }
}

impl fmt::Display for ViewBox {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [x, y, width, height] = self.0;
        write!(out, "{x} {y} {width} {height}")
    }
}

struct RectAttributes(SceneBox);

impl fmt::Display for RectAttributes {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let SceneBox {
            x,
            y,
            width,
            height,
        } = self.0;
        let [x, y, width, height] = [x, y, width, height].map(canonical_number);
        write!(out, r#"x="{x}" y="{y}" width="{width}" height="{height}""#)
    }
}

struct FontFamilies<'a>(&'a [SceneFontFamily<'a>]);

impl fmt::Display for FontFamilies<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, family) in self.0.iter().enumerate() {
            if index > 0 {
                out.write_str(", ")?;
            }
            match family {
                SceneFontFamily::Generic(family) => out.write_str(family.id())?,
                SceneFontFamily::Named(name) => crate::text::serialize_font_family_name(name, out)?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint_scene::tests::{scene, scope, with_sequence_paint};
    use crate::resources::{RenderResourcePolicy, ResourceLimitId, ResourceLimitPhase};
    use merman_model::OperationControl;

    #[test]
    fn compact_scene_admits_exact_bytes_and_keeps_the_first_terminal() {
        with_sequence_paint(|scene| {
            let policy = RenderResourcePolicy::unbounded_for_trusted_input();
            let golden_meter = OperationWorkMeter::new(policy);
            let golden = write_svg(scene, scope(), &golden_meter).unwrap();
            let exact_meter = OperationWorkMeter::new(
                policy
                    .with_limit(ResourceLimitId::MaxSvgBytes, golden.len())
                    .unwrap(),
            );
            assert_eq!(write_svg(scene, scope(), &exact_meter).unwrap(), golden);
            assert_eq!(exact_meter.projected_svg_bytes(), 0);

            let control = OperationControl::new();
            let short_meter = OperationWorkMeter::new_with_control(
                policy
                    .with_limit(ResourceLimitId::MaxSvgBytes, golden.len() - 1)
                    .unwrap(),
                control.clone(),
            );
            let mut writer = SceneSvgWriter::new(
                scope(),
                &short_meter,
                scene.markers.len(),
                SceneSvgWriteOptions::default(),
            );
            writer.out.observe_operation().unwrap();
            let Err(Error::ResourceLimitExceeded(first)) =
                writer.root(scene, SceneEdgeLayers::default())
            else {
                panic!("expected the SVG byte ceiling");
            };
            assert_eq!(first.phase, ResourceLimitPhase::SvgOutput);
            assert_eq!(first.limit, "max_svg_bytes");
            assert_eq!((first.actual, first.max), (golden.len(), golden.len() - 1));
            control.cancel();
            assert!(matches!(
                writer.out.finish(),
                Err(Error::ResourceLimitExceeded(error)) if error == first
            ));
        });
    }

    #[test]
    fn compact_scene_observes_cancellation_before_validation_and_inside_a_path() {
        let control = OperationControl::new();
        control.cancel();
        let policy = RenderResourcePolicy::unbounded_for_trusted_input();
        let meter = OperationWorkMeter::new_with_control(policy, control);
        let mut invalid_view = scene(&[], &[]);
        invalid_view.viewport.view_box.width = f64::NAN;
        assert!(matches!(
            write_svg(&invalid_view, scope(), &meter),
            Err(Error::Cancelled(error)) if error.phase == OperationPhase::Emit
        ));
        assert_eq!(meter.used(), 0);

        let control = OperationControl::new();
        let meter = OperationWorkMeter::new_with_control(policy, control.clone());
        let mut writer = SceneSvgWriter::new(scope(), &meter, 0, SceneSvgWriteOptions::default());
        writer.emit(format_args!("<svg>")).unwrap();
        let mut commands = [ScenePathCommand::LineTo([1.0, 1.0]); 130];
        commands[0] = ScenePathCommand::MoveTo([0.0, 0.0]);
        control.cancel_after_checkpoints(2);
        assert!(matches!(
            writer.path_open(&commands),
            Err(Error::Cancelled(error)) if error.phase == OperationPhase::Emit
        ));
        assert_eq!(writer.out.as_str().matches(['L', 'H']).count(), 63);
    }

    /// A 10×10 triangle pointing at +x with its tip as the reference point.
    const TRIANGLE_COMMANDS: [ScenePathCommand; 4] = [
        ScenePathCommand::MoveTo([0.0, 0.0]),
        ScenePathCommand::LineTo([10.0, 5.0]),
        ScenePathCommand::LineTo([0.0, 10.0]),
        ScenePathCommand::Close,
    ];
    const BLACK: SceneColor = SceneColor {
        red: 0.0,
        green: 0.0,
        blue: 0.0,
        alpha: 1.0,
    };

    #[allow(clippy::too_many_arguments)]
    fn with_marker_scene<T>(
        units: SceneMarkerUnits,
        orient: SceneMarkerOrient,
        marker_commands: &'static [ScenePathCommand],
        edge: &'static [ScenePathCommand],
        start: Option<SceneMarkerRef>,
        end: Option<SceneMarkerRef>,
        stroke_width: f64,
        run: impl FnOnce(&PaintScene<'_>, &OperationWorkMeter) -> T,
    ) -> T {
        let markers = [SceneMarker {
            view_box: Some(SceneBox {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            }),
            reference: [10.0, 5.0],
            width: 10.0,
            height: 10.0,
            units,
            orient,
            round_stroke: false,
            commands: marker_commands,
            paint: ScenePaint {
                fill: Some(BLACK),
                stroke: None,
            },
            extra_parts: &[],
            overflow_visible: None,
        }];
        let items = [SceneItem::Path(ScenePath {
            commands: edge,
            paint: ScenePaint {
                fill: None,
                stroke: Some(SceneStroke::new(BLACK, stroke_width)),
            },
            start_marker: start,
            end_marker: end,
        })];
        let groups = [SceneGroup {
            id: None,
            role: SceneRole::Edge,
            effects: None,
            interaction: None,
            items: &items,
        }];
        let scene = PaintScene {
            viewport: SceneViewport {
                view_box: SceneBox {
                    x: -20.0,
                    y: -20.0,
                    width: 140.0,
                    height: 140.0,
                },
                width: 140.0,
                height: 140.0,
                canvas: None,
            },
            metadata: SceneMetadata {
                title: None,
                description: None,
            },
            markers: &markers,
            groups: &groups,
        };
        let policy = RenderResourcePolicy::unbounded_for_trusted_input();
        let meter = OperationWorkMeter::new(policy);
        run(&scene, &meter)
    }

    fn inline_svg(scene: &PaintScene<'_>, meter: &OperationWorkMeter) -> String {
        write_svg_with_edge_layers_and_options(
            scene,
            scope(),
            meter,
            SceneEdgeLayers::default(),
            SceneSvgWriteOptions {
                inline_markers: true,
            },
        )
        .unwrap()
    }

    #[test]
    fn inline_markers_paint_marker_geometry_without_marker_elements() {
        with_marker_scene(
            SceneMarkerUnits::UserSpaceOnUse,
            SceneMarkerOrient::Auto,
            &TRIANGLE_COMMANDS,
            &[
                ScenePathCommand::MoveTo([10.0, 20.0]),
                ScenePathCommand::LineTo([50.0, 20.0]),
            ],
            None,
            Some(SceneMarkerRef(0)),
            2.0,
            |scene, meter| {
                let svg = inline_svg(scene, meter);
                assert!(!svg.contains("<marker"), "{svg}");
                assert!(!svg.contains("marker-end"), "{svg}");
                // Reference point (10,5) lands on the vertex (50,20) with a +x tangent.
                assert!(svg.contains("M40 15L50 20L40 25Z"), "{svg}");

                let attribute_mode =
                    write_svg_with_edge_layers(scene, scope(), meter, SceneEdgeLayers::default())
                        .unwrap();
                assert!(attribute_mode.contains("<marker"), "{attribute_mode}");
                assert!(attribute_mode.contains("marker-end="), "{attribute_mode}");
            },
        );
    }

    #[test]
    fn inline_markers_scale_by_stroke_width_and_follow_the_start_tangent() {
        with_marker_scene(
            SceneMarkerUnits::StrokeWidth,
            SceneMarkerOrient::Auto,
            &TRIANGLE_COMMANDS,
            &[
                ScenePathCommand::MoveTo([60.0, 60.0]),
                ScenePathCommand::LineTo([60.0, 10.0]),
            ],
            Some(SceneMarkerRef(0)),
            None,
            2.0,
            |scene, meter| {
                let svg = inline_svg(scene, meter);
                // Scale 2 around the reference, rotated -90° to follow the upward tangent:
                // (0,0)->(50,80), (10,5)->(60,60), (0,10)->(70,80).
                assert!(svg.contains("M50 80L60 60L70 80Z"), "{svg}");
            },
        );
    }

    #[test]
    fn multi_run_text_splits_into_anchored_text_elements() {
        let runs = [
            SceneTextRun {
                text: "First",
                position: [10.0, 20.0],
                dy: 4.0,
            },
            SceneTextRun {
                text: "Second",
                position: [10.0, 35.0],
                dy: 0.0,
            },
        ];
        let items = [SceneItem::TextRuns(SceneTextRuns {
            runs: &runs,
            anchor: SceneTextAnchor::Start,
            baseline: SceneTextBaseline::Alphabetic,
            style: SceneTextStyle {
                families: &[SceneFontFamily::Generic(GenericFontFamily::SansSerif)],
                size: 14.0,
                weight: None,
                style: FontStyle::Normal,
                fill: BLACK,
            },
            text_length: None,
            reserved_bounds: None,
        })];
        let groups = [SceneGroup {
            id: None,
            role: SceneRole::Node,
            effects: None,
            interaction: None,
            items: &items,
        }];
        let scene = PaintScene {
            viewport: SceneViewport {
                view_box: SceneBox {
                    x: 0.0,
                    y: 0.0,
                    width: 100.0,
                    height: 100.0,
                },
                width: 100.0,
                height: 100.0,
                canvas: None,
            },
            metadata: SceneMetadata {
                title: None,
                description: None,
            },
            markers: &[],
            groups: &groups,
        };
        let policy = RenderResourcePolicy::unbounded_for_trusted_input();
        let meter = OperationWorkMeter::new(policy);
        let svg = write_svg(&scene, scope(), &meter).unwrap();
        assert!(!svg.contains("<tspan"), "{svg}");
        assert_eq!(svg.matches("<text ").count(), 2, "{svg}");
        assert!(svg.contains(r#"<text x="10" y="24" "#), "{svg}");
        assert!(svg.contains(r#"<text x="10" y="35" "#), "{svg}");
        assert!(
            svg.contains(">First</text>") && svg.contains(">Second</text>"),
            "{svg}"
        );
    }

    #[test]
    fn inline_markers_rotate_cubic_marker_geometry() {
        let hook = &[
            ScenePathCommand::MoveTo([0.0, 5.0]),
            ScenePathCommand::CubicTo {
                control1: [6.0, 0.0],
                control2: [10.0, 2.0],
                end: [10.0, 5.0],
            },
        ];
        with_marker_scene(
            SceneMarkerUnits::UserSpaceOnUse,
            SceneMarkerOrient::Auto,
            hook,
            // Edge arriving from the left into (50, 20): tangent +x, no rotation.
            &[
                ScenePathCommand::MoveTo([10.0, 20.0]),
                ScenePathCommand::LineTo([50.0, 20.0]),
            ],
            None,
            Some(SceneMarkerRef(0)),
            2.0,
            |scene, meter| {
                let svg = inline_svg(scene, meter);
                // Reference (10,5) on vertex (50,20): (0,5)->(40,20), (6,0)->(46,15),
                // (10,2)->(50,17), (10,5)->(50,20).
                assert!(svg.contains("M40 20C46 15 50 17 50 20"), "{svg}");
            },
        );
    }
}
