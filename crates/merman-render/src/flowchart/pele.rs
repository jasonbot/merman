//! Project Flowchart occurrences into the Pele compound Sugiyama layout engine.
//!
//! The adapter measures with the shared Flowchart measurement helpers, mirrors
//! Pele's `diagrams/flowchart/render.ts` projection (group padding, self-loop
//! box growth, spacing defaults), and reports geometry through the same
//! `FlowchartLayout` contract as the Dagre adapter.

use super::{
    FlowchartClassDefinitions, FlowchartEdgeOwners, FlowchartRenderModelRef,
    FlowchartSvgLabelSidecarBuilder,
};
use crate::layout_work::OperationLayoutWorkControl;
use crate::model::{
    Bounds, FlowchartLayout, LayoutCluster, LayoutEdge, LayoutLabel, LayoutNode, LayoutPoint,
};
use crate::{LayoutExecution, Result};
use merman_layout_pele::compound::{self, CEdge, CNode, Dir};
use merman_layout_pele::layered::LayeredOptions;
use merman_model::families::flowchart::{
    FlowchartRenderContext, render_graph::RenderGraph as FlowchartModel,
};
use merman_model::presentation::PresentationConfig;
use merman_render_flow::layout_config::FlowchartConfigView;
use merman_render_flow::measured::{FlowchartMeasurement, MeasuredLabel};
use merman_render_flow::projection::{FlowchartEdgeKey, ProjectedFlowchartEdge};
use merman_render_flow::svg_label::FlowchartSvgLabelOwner;
use std::collections::HashMap;

// Pele `render.ts` spacing and loop constants (NODE_SEP/EDGE_SEP/RANK_SEP/PORT_SEP/LOOP).
const NODE_SEP: f64 = 40.0;
const EDGE_SEP: f64 = 16.0;
const RANK_SEP: f64 = 48.0;
const PORT_SEP: f64 = 20.0;
const LOOP: f64 = 26.0;
/// Pele passes `markerTrim('arrow_point')` (= ARROW - 1) unconditionally; the
/// classic point-end marker ink is 8px deep.
const HEAD_ROOM: f64 = 7.0;

fn seq(value: usize, work: &OperationLayoutWorkControl) -> Result<i32> {
    i32::try_from(value).map_err(|_| work.record_arithmetic_overflow().into())
}

#[allow(
    clippy::too_many_arguments,
    reason = "The adapter receives prepared measurement inputs."
)]
pub(crate) fn layout(
    model: &FlowchartModel,
    render_context: &FlowchartRenderContext,
    class_defs: &FlowchartClassDefinitions<'_>,
    config: &PresentationConfig,
    execution: &LayoutExecution<'_>,
    labels: Option<&FlowchartSvgLabelSidecarBuilder>,
    edge_styles: &crate::svg::FlowchartEdgeStylePlan,
) -> Result<FlowchartLayout> {
    OperationLayoutWorkControl::scope(execution.work_meter(), |work| {
        work.charge_adapter(0)?;
        let view = FlowchartRenderModelRef::new(model, render_context);
        let measurement = FlowchartMeasurement::new(
            view,
            class_defs,
            config,
            execution.text_measurer(),
            execution.math_renderer(),
            labels,
            edge_styles,
        );
        let mut graph = PeleGraph::measure(view, &measurement, config, work)?;
        let options = layered_options(view, config);
        let result = compound::compound_layout(
            &mut graph.cnodes,
            &mut graph.cedges,
            graph.root_dir,
            &options,
        );
        work.charge_adapter(graph.cnodes.len() + graph.cedges.len())?;
        graph.project(view, &measurement, result, work)
    })
}

/// Pele `numberOption`: a positive finite override, capped, else the default.
fn spacing(config: &PresentationConfig, key: &str, fallback: f64) -> f64 {
    config
        .get_path(&["flowchart", key])
        .and_then(serde_json::Value::as_f64)
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| value.min(2000.0))
        .unwrap_or(fallback)
}

fn layered_options(
    view: FlowchartRenderModelRef<'_>,
    config: &PresentationConfig,
) -> LayeredOptions {
    let config_view = FlowchartConfigView::new(config);
    let curve = config_view.effective_edge_interpolation(view.semantic, false);
    LayeredOptions {
        node_sep: spacing(config, "nodeSpacing", NODE_SEP),
        edge_sep: EDGE_SEP,
        rank_sep: spacing(config, "rankSpacing", RANK_SEP),
        port_sep: PORT_SEP,
        tracks: curve.starts_with("step"),
        straight: curve == "linear",
        apart: false,
        head_room: HEAD_ROOM,
        groups: None,
        order_only: false,
    }
}

fn dir_name(dir: Dir) -> &'static str {
    match dir {
        Dir::Tb => "TB",
        Dir::Bt => "BT",
        Dir::Lr => "LR",
        Dir::Rl => "RL",
    }
}

/// How much of a node's side its edges may spread along, measured across the
/// flow. Mermaid shape names take Pele's `shapeSpan` formulas; unknown
/// (rect-like) shapes keep the flat side minus Pele's corner allowance.
fn shape_span(shape: Option<&str>, width: f64, height: f64, sideways: bool) -> f64 {
    let along = if sideways { height } else { width };
    let span = match shape {
        Some(
            "circle" | "circ" | "doublecircle" | "double-circle" | "dbl-circ" | "ellipse"
            | "diamond" | "diam" | "decision" | "question" | "sm-circ" | "small-circle" | "start"
            | "fr-circ" | "framed-circle" | "stop" | "f-circ" | "filled-circle" | "junction"
            | "cross-circ" | "crossed-circle" | "summary" | "stateStart" | "stateEnd" | "choice"
            | "cloud" | "bang",
        ) => along * 0.6,
        Some("stadium" | "terminal" | "pill") => {
            if sideways {
                height * 0.6
            } else {
                width - height
            }
        }
        Some("hexagon" | "hex" | "prepare") => {
            if sideways {
                height * 0.5
            } else {
                width - height / 2.0 - 12.0
            }
        }
        _ => along - 24.0,
    };
    span.max(0.0)
}

struct LeafBinding {
    /// Index into `view.nodes`, or into `view.subgraphs` when `collapsed`.
    ordinal: usize,
    collapsed: bool,
    width: f64,
    height: f64,
    label: MeasuredLabel,
}

struct GroupBinding {
    ordinal: usize,
    title: Option<MeasuredLabel>,
}

struct EdgeBinding<'a> {
    key: FlowchartEdgeKey,
    projected: ProjectedFlowchartEdge<'a>,
    label: Option<MeasuredLabel>,
    /// Stacking ordinal among the self-loops on this node.
    loop_index: Option<usize>,
}

struct PeleGraph<'a> {
    cnodes: Vec<CNode>,
    cedges: Vec<CEdge>,
    /// Cnode indices of leaf nodes (including collapsed groups), in order.
    leaf_slots: Vec<usize>,
    leaves: Vec<LeafBinding>,
    /// Cnode indices of groups, in order.
    group_slots: Vec<usize>,
    groups: Vec<GroupBinding>,
    edges: Vec<EdgeBinding<'a>>,
    root_dir: Dir,
}

impl<'a> PeleGraph<'a> {
    fn measure(
        view: FlowchartRenderModelRef<'a>,
        measurement: &FlowchartMeasurement<'_>,
        config: &PresentationConfig,
        work: &mut OperationLayoutWorkControl,
    ) -> Result<Self> {
        let settings = &measurement.settings;
        let root_dir = compound::direction(view.direction.as_deref().unwrap_or("TB"));
        let neo = crate::config::mermaid_config_diagram_look(config).is_neo();
        let capacity = work.checked_add(view.nodes.len(), view.subgraphs.len())?;
        work.charge_adapter(capacity)?;
        let mut cnodes = work.try_vec_with_capacity(capacity)?;
        let mut leaf_slots = work.try_vec_with_capacity(view.nodes.len())?;
        let mut leaves = work.try_vec_with_capacity(view.nodes.len())?;
        let mut group_slots = work.try_vec_with_capacity(view.subgraphs.len())?;
        let mut groups = work.try_vec_with_capacity(view.subgraphs.len())?;
        let mut endpoints: HashMap<&'a str, usize> = work.try_hash_map(capacity)?;

        // Groups come first so parent links resolve for any declaration order.
        for (ordinal, group) in view.semantic.subgraphs.iter().enumerate() {
            work.charge_adapter(group.id.len())?;
            if view.collapsed_replacement(&group.id).is_some()
                || endpoints.contains_key(group.id.as_str())
            {
                continue;
            }
            if view.is_subgraph_collapsed(&group.id) {
                let metrics = measurement
                    .subgraph_title(group, ordinal, |units| work.charge_adapter(units))?;
                let (width, height) =
                    merman_render_flow::node_geometry::flowchart_node_render_dimensions(
                        Some("collapsedGroup"),
                        metrics,
                        settings.cluster_padding,
                        neo,
                    );
                let slot = cnodes.len();
                let mut cnode = compound::cnode(width, height, -1);
                cnode.seq = seq(work.checked_add(view.nodes.len(), ordinal)?, work)?;
                cnodes.push(cnode);
                endpoints.insert(&group.id, slot);
                leaf_slots.push(slot);
                leaves.push(LeafBinding {
                    ordinal,
                    collapsed: true,
                    width,
                    height,
                    label: MeasuredLabel {
                        width: metrics.width,
                        height: metrics.height,
                    },
                });
                continue;
            }
            let padding = settings.cluster_padding;
            let title = (!view.subgraph_title_for_render(ordinal, group).is_empty())
                .then(|| {
                    measurement.subgraph_title(group, ordinal, |units| work.charge_adapter(units))
                })
                .transpose()?
                .map(|metrics| MeasuredLabel {
                    width: metrics.width,
                    height: metrics.height,
                });
            let mut cnode = compound::cnode(0.0, 0.0, -1);
            cnode.is_group = true;
            cnode.dir = group.dir.as_deref().map(compound::direction);
            cnode.pad_x = padding;
            cnode.pad_top = title.as_ref().map_or(padding, |title| {
                padding
                    + settings.title_margin_top.max(0.0)
                    + title.height
                    + settings.title_margin_bottom.max(0.0)
            });
            cnode.pad_bottom = padding;
            cnode.min_w =
                (title.as_ref().map_or(0.0, |title| title.width) + 2.0 * padding - 12.0).max(0.0);
            cnode.seq = seq(work.checked_add(view.nodes.len(), ordinal)?, work)?;
            cnode.span = f64::INFINITY;
            let slot = cnodes.len();
            cnodes.push(cnode);
            endpoints.insert(&group.id, slot);
            group_slots.push(slot);
            groups.push(GroupBinding { ordinal, title });
        }

        for (ordinal, node) in view.semantic.nodes.iter().enumerate() {
            work.charge_adapter(node.id.len())?;
            if endpoints.contains_key(node.id.as_str())
                || view.collapsed_replacement(&node.id).is_some()
                || view.is_subgraph_collapsed(&node.id)
            {
                continue;
            }
            let slot = cnodes.len();
            let mut cnode = compound::cnode(0.0, 0.0, -1);
            cnode.seq = seq(ordinal, work)?;
            cnodes.push(cnode);
            endpoints.insert(&node.id, slot);
            leaf_slots.push(slot);
            // Measured once parents are known; patched into the cnode below.
            leaves.push(LeafBinding {
                ordinal,
                collapsed: false,
                width: 0.0,
                height: 0.0,
                label: MeasuredLabel {
                    width: 0.0,
                    height: 0.0,
                },
            });
        }

        for (child, parent) in view.visible_memberships() {
            work.charge_adapter(1)?;
            if let (Some(&child_slot), Some(&parent_slot)) =
                (endpoints.get(child), endpoints.get(parent))
                && cnodes[parent_slot].is_group
            {
                cnodes[child_slot].parent =
                    i32::try_from(parent_slot).map_err(|_| work.record_arithmetic_overflow())?;
            }
        }

        let effective_dir = |cnodes: &[CNode], slot: usize| {
            let mut current = Some(slot);
            for _ in 0..cnodes.len() {
                let Some(slot) = current else { break };
                if let Some(dir) = cnodes[slot].dir {
                    return dir;
                }
                let parent = cnodes[slot].parent;
                current = usize::try_from(parent).ok();
            }
            root_dir
        };

        // Leaf measurement needs the node's effective direction for wrapping.
        for (position, &slot) in leaf_slots.iter().enumerate() {
            let leaf = &mut leaves[position];
            if leaf.collapsed {
                continue;
            }
            let node = &view.nodes[leaf.ordinal];
            work.charge_adapter(1)?;
            let dir = effective_dir(&cnodes, slot);
            let measured = measurement.node(
                node,
                FlowchartSvgLabelOwner::Node(leaf.ordinal),
                dir_name(dir),
                |units| work.charge_adapter(units),
            )?;
            let sideways = matches!(dir, Dir::Lr | Dir::Rl);
            cnodes[slot].w = measured.width;
            cnodes[slot].h = measured.height;
            cnodes[slot].span = shape_span(
                node.layout_shape.as_deref(),
                measured.width,
                measured.height,
                sideways,
            );
            leaf.width = measured.width;
            leaf.height = measured.height;
            leaf.label = measured.label;
        }

        // Match Mermaid: groups crossed by edges inherit their parent's direction.
        work.charge_adapter(view.edges.len())?;
        let mut ends = work.try_vec_with_capacity(view.edges.len())?;
        for (_, projected) in view.projected_edges() {
            let endpoint = |id: &str| endpoints.get(id).map_or(-1, |&slot| slot as i64);
            ends.push((endpoint(projected.from), endpoint(projected.to)));
        }
        compound::inherit_crossed_directions(&mut cnodes, &ends);

        let mut cedges = work.try_vec_with_capacity(view.edges.len())?;
        let mut edges = work.try_vec_with_capacity(view.edges.len())?;
        let mut loop_counts = work.try_filled(cnodes.len(), 0usize)?;
        for (key, projected) in view.projected_edges() {
            work.charge_adapter(1)?;
            let (Some(&src), Some(&dst)) =
                (endpoints.get(projected.from), endpoints.get(projected.to))
            else {
                // Pele skips edges whose endpoints left the visible graph.
                continue;
            };
            let edge = projected.semantic;
            let label = measurement.edge_label(edge, key)?;
            let label_w = label.as_ref().map_or(0.0, |label| label.width + 12.0);
            let label_h = label.as_ref().map_or(0.0, |label| label.height + 4.0);
            let mut loop_index = None;
            if src == dst && !cnodes[src].is_group {
                // A self-loop sits beside the node, across the flow, and the
                // node's box grows to hold it (`render.ts` LOOP handling).
                let k = loop_counts[src];
                loop_counts[src] = k + 1;
                loop_index = Some(k);
                if matches!(effective_dir(&cnodes, src), Dir::Lr | Dir::Rl) {
                    cnodes[src].h +=
                        2.0 * (LOOP + label.as_ref().map_or(0.0, |label| label.height + 8.0));
                } else {
                    cnodes[src].w +=
                        2.0 * (LOOP + label.as_ref().map_or(0.0, |label| label.width + 12.0));
                }
            }
            cedges.push(CEdge {
                src,
                dst,
                minlen: i32::try_from(edge.length.max(1))
                    .map_err(|_| work.record_arithmetic_overflow())?,
                label_w,
                label_h,
                route: Vec::new(),
                label_x: 0.0,
                label_y: 0.0,
            });
            edges.push(EdgeBinding {
                key,
                projected,
                label,
                loop_index,
            });
        }

        Ok(Self {
            cnodes,
            cedges,
            leaf_slots,
            leaves,
            group_slots,
            groups,
            edges,
            root_dir,
        })
    }

    fn project(
        self,
        view: FlowchartRenderModelRef<'_>,
        measurement: &FlowchartMeasurement<'_>,
        result: compound::CompoundResult,
        work: &mut OperationLayoutWorkControl,
    ) -> Result<FlowchartLayout> {
        let settings = &measurement.settings;
        let node_count = work.checked_add(self.leaf_slots.len(), self.group_slots.len())?;
        let mut nodes = work.try_vec_with_capacity(node_count)?;
        let mut leaf_pos = work.try_filled(self.cnodes.len(), usize::MAX)?;
        for (position, &slot) in self.leaf_slots.iter().enumerate() {
            leaf_pos[slot] = position;
        }
        for (&slot, leaf) in self.leaf_slots.iter().zip(&self.leaves) {
            let cnode = &self.cnodes[slot];
            let id = if leaf.collapsed {
                view.subgraphs[leaf.ordinal].id.as_str()
            } else {
                view.nodes[leaf.ordinal].id.as_str()
            };
            work.charge_adapter(id.len())?;
            nodes.push(LayoutNode {
                id: work.try_string(id)?,
                x: cnode.x,
                y: cnode.y,
                width: leaf.width,
                height: leaf.height,
                is_cluster: false,
                label_width: Some(leaf.label.width),
                label_height: Some(leaf.label.height),
            });
        }

        let padding = settings.cluster_padding;
        let mut clusters = work.try_vec_with_capacity(self.group_slots.len())?;
        for (&slot, group) in self.group_slots.iter().zip(&self.groups) {
            let cnode = &self.cnodes[slot];
            let subgraph = &view.subgraphs[group.ordinal];
            work.charge_adapter(subgraph.id.len())?;
            let top = cnode.y - cnode.h / 2.0;
            let title_label = group.title.as_ref().map_or(
                LayoutLabel {
                    x: cnode.x,
                    y: cnode.y,
                    width: 0.0,
                    height: 0.0,
                },
                |title| LayoutLabel {
                    x: cnode.x,
                    y: top + padding + settings.title_margin_top.max(0.0) + title.height / 2.0,
                    width: title.width,
                    height: title.height,
                },
            );
            let (title_width, title_height) = (title_label.width, title_label.height);
            clusters.push(LayoutCluster {
                id: work.try_string(&subgraph.id)?,
                x: cnode.x,
                y: cnode.y,
                width: cnode.w,
                height: cnode.h,
                diff: 0.0,
                offset_y: 0.0,
                title: work.try_string(view.subgraph_title_for_render(group.ordinal, subgraph))?,
                title_label,
                requested_dir: subgraph.dir.clone(),
                effective_dir: dir_name(self.effective_dir(slot)).to_owned(),
                padding,
                title_margin_top: settings.title_margin_top,
                title_margin_bottom: settings.title_margin_bottom,
            });
            nodes.push(LayoutNode {
                id: work.try_string(&subgraph.id)?,
                x: cnode.x,
                y: cnode.y,
                width: cnode.w,
                height: cnode.h,
                is_cluster: true,
                label_width: Some(title_width),
                label_height: Some(title_height),
            });
        }

        let mut edges = work.try_vec_with_capacity(self.cedges.len())?;
        let mut edge_keys = work.try_vec_with_capacity(self.cedges.len())?;
        for (cedge, binding) in self.cedges.iter().zip(&self.edges) {
            let edge = binding.projected.semantic;
            work.charge_adapter(edge.id.len() + cedge.route.len())?;
            let points = if let Some(k) = binding.loop_index.filter(|_| cedge.route.is_empty()) {
                let src = &self.cnodes[cedge.src];
                let leaf = &self.leaves[leaf_pos[cedge.src]];
                let sideways = matches!(self.effective_dir(cedge.src), Dir::Lr | Dir::Rl);
                self_loop_points(src, leaf, k, sideways)
            } else {
                cedge
                    .route
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|&[x, y, _]| LayoutPoint { x, y })
                    .collect()
            };
            let label = binding.label.as_ref().map(|label| LayoutLabel {
                x: cedge.label_x,
                y: cedge.label_y,
                width: label.width,
                height: label.height,
            });
            edges.push(LayoutEdge {
                id: work.try_string(edge.id.as_str())?,
                from: work.try_string(binding.projected.from)?,
                to: work.try_string(binding.projected.to)?,
                from_cluster: self.cnodes[cedge.src]
                    .is_group
                    .then(|| work.try_string(binding.projected.from))
                    .transpose()?,
                to_cluster: self.cnodes[cedge.dst]
                    .is_group
                    .then(|| work.try_string(binding.projected.to))
                    .transpose()?,
                points,
                label,
                start_label_left: None,
                start_label_right: None,
                end_label_left: None,
                end_label_right: None,
                start_marker: None,
                end_marker: None,
                stroke_dasharray: None,
            });
            edge_keys.push(binding.key);
        }

        let bounds = (!nodes.is_empty()).then_some(Bounds {
            min_x: 0.0,
            min_y: 0.0,
            max_x: result.width,
            max_y: result.height,
        });
        let mut dom_node_order_by_root = HashMap::new();
        if !view.subgraphs.is_empty() {
            work.charge_adapter(nodes.len() + 1)?;
            let mut order = work.try_vec_with_capacity(nodes.len())?;
            for node in &nodes {
                work.charge_adapter(node.id.len())?;
                order.push(work.try_string(&node.id)?);
            }
            dom_node_order_by_root = work.try_hash_map(1)?;
            dom_node_order_by_root.insert(String::new(), order);
        }

        Ok(FlowchartLayout {
            nodes,
            shape_geometries: Vec::new(),
            edges,
            edge_owners: FlowchartEdgeOwners::new(edge_keys),
            clusters,
            bounds,
            dom_node_order_by_root,
            uses_elk_adapter_dom: false,
            route_contract: crate::graph_layout::RouteContract::DagreParity,
            placement: Default::default(),
        })
    }

    fn effective_dir(&self, slot: usize) -> Dir {
        let mut current = Some(slot);
        for _ in 0..self.cnodes.len() {
            let Some(slot) = current else { break };
            if let Some(dir) = self.cnodes[slot].dir {
                return dir;
            }
            let parent = self.cnodes[slot].parent;
            current = usize::try_from(parent).ok();
        }
        self.root_dir
    }
}

/// A rectangular loop beside the node, across the flow, matching Pele's
/// `loopPath` reach and spread for the k-th self-loop on one node.
fn self_loop_points(
    cnode: &CNode,
    leaf: &LeafBinding,
    k: usize,
    sideways: bool,
) -> Vec<LayoutPoint> {
    let (w, h) = (leaf.width, leaf.height);
    let half = if sideways { w } else { h } / 2.0;
    let spread = (half - 4.0).min(8.0 + 6.0 * k as f64).max(4.0);
    let reach = LOOP + 8.0 * k as f64;
    if sideways {
        let edge = cnode.y + h / 2.0;
        vec![
            LayoutPoint {
                x: cnode.x - spread,
                y: edge,
            },
            LayoutPoint {
                x: cnode.x - spread,
                y: edge + reach,
            },
            LayoutPoint {
                x: cnode.x + spread,
                y: edge + reach,
            },
            LayoutPoint {
                x: cnode.x + spread,
                y: edge,
            },
        ]
    } else {
        let edge = cnode.x + w / 2.0;
        vec![
            LayoutPoint {
                x: edge,
                y: cnode.y - spread,
            },
            LayoutPoint {
                x: edge + reach,
                y: cnode.y - spread,
            },
            LayoutPoint {
                x: edge + reach,
                y: cnode.y + spread,
            },
            LayoutPoint {
                x: edge,
                y: cnode.y + spread,
            },
        ]
    }
}

#[cfg(test)]
mod tests;
