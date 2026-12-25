//! End-to-end checks of the Pele Flowchart adapter through family preparation.

use super::*;
use crate::environment::RenderEnvironment;
use crate::family;
use crate::{Error, LayoutOptions};
use merman_core::{MermaidEngine, ParseOptions};
use merman_model::family::DiagramFamilyId;

fn pele_layout(source: &str) -> FlowchartLayout {
    let parsed = MermaidEngine::new()
        .parse_diagram_for_render_model_sync(source, ParseOptions::strict())
        .expect("parse")
        .expect("flowchart model")
        .into_presentation();
    let session = RenderEnvironment::deterministic()
        .begin_session()
        .expect("session");
    let artifact = family::prepare(&parsed, &LayoutOptions::default(), session)
        .expect("pele layout should prepare");
    let geometry = artifact.layout_geometry_json().expect("layout geometry");
    let layout = &geometry["layout"];
    let layout = if layout["FlowchartV2"].is_null() {
        layout["AgentflowDiagram"].clone()
    } else {
        layout["FlowchartV2"].clone()
    };
    serde_json::from_value(layout).expect("flowchart layout projection")
}

fn pele_layout_json(source: &str) -> serde_json::Value {
    let parsed = MermaidEngine::new()
        .parse_diagram_for_render_model_sync(source, ParseOptions::strict())
        .expect("parse")
        .expect("flowchart model")
        .into_presentation();
    let session = RenderEnvironment::deterministic()
        .begin_session()
        .expect("session");
    let geometry = family::prepare(&parsed, &LayoutOptions::default(), session)
        .expect("pele layout should prepare")
        .layout_geometry_json()
        .expect("layout geometry");
    let value: &serde_json::Value = geometry.as_ref();
    value.clone()
}

fn assert_non_overlapping_boxes(layout: &FlowchartLayout) {
    for (i, a) in layout.nodes.iter().enumerate() {
        for b in &layout.nodes[i + 1..] {
            let overlap = (a.x - b.x).abs() * 2.0 < a.width + b.width
                && (a.y - b.y).abs() * 2.0 < a.height + b.height;
            assert!(
                !overlap,
                "node boxes overlap: {} vs {} ({a:?}, {b:?})",
                a.id, b.id
            );
        }
    }
}

fn assert_bounds_contain_nodes(layout: &FlowchartLayout) {
    let bounds = layout.bounds.as_ref().expect("bounds");
    for node in &layout.nodes {
        assert!(
            node.x - node.width / 2.0 >= bounds.min_x - 0.01
                && node.x + node.width / 2.0 <= bounds.max_x + 0.01
                && node.y - node.height / 2.0 >= bounds.min_y - 0.01
                && node.y + node.height / 2.0 <= bounds.max_y + 0.01,
            "node {} escapes bounds {bounds:?}: {node:?}",
            node.id
        );
    }
}

#[test]
fn two_nodes_one_edge_layout_is_deterministic_and_connected() {
    let source = "---\nconfig:\n  layout: pele\n---\nflowchart TD\nA[Alpha] --> B[Beta]\n";
    assert_eq!(
        pele_layout_json(source),
        pele_layout_json(source),
        "two runs must agree"
    );
    let layout = pele_layout(source);

    assert_eq!(layout.nodes.len(), 2);
    assert_eq!(layout.edges.len(), 1);
    assert_non_overlapping_boxes(&layout);
    assert_bounds_contain_nodes(&layout);

    let a = layout.nodes.iter().find(|node| node.id == "A").unwrap();
    let b = layout.nodes.iter().find(|node| node.id == "B").unwrap();
    let edge = &layout.edges[0];
    assert!(edge.points.len() >= 2, "route needs ends: {edge:?}");
    let near = |point: &LayoutPoint, node: &LayoutNode| {
        (point.x - node.x).abs() <= node.width / 2.0 + 1.0
            && (point.y - node.y).abs() <= node.height / 2.0 + 1.0
    };
    assert!(
        near(edge.points.first().unwrap(), a),
        "route starts at A: {edge:?}"
    );
    assert!(
        near(edge.points.last().unwrap(), b),
        "route ends at B: {edge:?}"
    );
}

#[test]
fn cluster_with_cross_border_edge() {
    let source = "---\nconfig:\n  layout: pele\n---\nflowchart TD\nsubgraph G[Group]\nA[Alpha]\nend\nA --> B[Beta]\n";
    let layout = pele_layout(source);
    assert_eq!(layout.clusters.len(), 1);
    let cluster = &layout.clusters[0];
    assert_eq!(cluster.id, "G");
    assert_eq!(cluster.title, "Group");
    assert!(cluster.width > 0.0 && cluster.height > 0.0);
    let a = layout.nodes.iter().find(|node| node.id == "A").unwrap();
    assert!(
        (a.x - cluster.x).abs() * 2.0 < cluster.width
            && (a.y - cluster.y).abs() * 2.0 < cluster.height,
        "A sits inside its cluster: {a:?} vs {cluster:?}"
    );
    assert_eq!(layout.edges.len(), 1);
    assert!(layout.edges[0].points.len() >= 2);
    assert_bounds_contain_nodes(&layout);
}

#[test]
fn lr_direction_flows_sideways() {
    let source =
        "---\nconfig:\n  layout: pele\n---\nflowchart LR\nA[Alpha] --> B[Beta] --> C[Gamma]\n";
    let layout = pele_layout(source);
    let x = |id: &str| layout.nodes.iter().find(|node| node.id == id).unwrap().x;
    assert!(x("A") < x("B") && x("B") < x("C"), "LR ranks: {layout:?}");
    assert_non_overlapping_boxes(&layout);
}

#[test]
fn self_loop_and_parallel_edges_are_sane() {
    let source =
        "---\nconfig:\n  layout: pele\n---\nflowchart TD\nA[Alpha] --> A\nA --> B[Beta]\nA --> B\n";
    let layout = pele_layout(source);
    assert_eq!(layout.edges.len(), 3);
    let loop_edge = layout
        .edges
        .iter()
        .find(|edge| edge.from == "A" && edge.to == "A")
        .expect("self loop");
    assert!(
        loop_edge.points.len() >= 2,
        "self loop gets a drawn route: {loop_edge:?}"
    );
    let a = layout.nodes.iter().find(|node| node.id == "A").unwrap();
    assert!(
        loop_edge
            .points
            .iter()
            .all(|point| point.x >= a.x - a.width / 2.0 - 0.01),
        "loop stays beside A: {loop_edge:?}"
    );
    assert_bounds_contain_nodes(&layout);
}

#[cfg(feature = "parity-svg")]
#[test]
fn painters_consume_the_layout_unchanged() {
    let parsed = MermaidEngine::new()
        .parse_diagram_for_render_model_sync(
            "---\nconfig:\n  layout: pele\n---\nflowchart TD\nsubgraph G[Group]\nA[Alpha]\nend\nA -->|edge label| B[Beta]\n",
            ParseOptions::strict(),
        )
        .expect("parse")
        .expect("flowchart model")
        .into_presentation();
    let session = RenderEnvironment::deterministic()
        .begin_session()
        .expect("session");
    let svg = family::prepare(&parsed, &LayoutOptions::default(), session)
        .expect("pele layout should prepare")
        .render_svg(&Default::default(), &Default::default())
        .expect("pele layout should paint")
        .svg()
        .to_owned();
    for needle in ["Alpha", "Beta", "Group", "edge label"] {
        assert!(svg.contains(needle), "svg misses {needle}");
    }
}

#[cfg(feature = "diagram-agentflow")]
#[test]
fn agentflow_runs_through_the_same_dispatch() {
    let layout =
        pele_layout("---\nconfig:\n  layout: pele\n---\nagentflow-beta\nA[Alpha] --> B[Beta]\n");
    assert_eq!(layout.nodes.len(), 2);
    assert_eq!(layout.edges.len(), 1);
    assert_bounds_contain_nodes(&layout);
}

#[test]
fn single_node_without_edges() {
    let layout = pele_layout("---\nconfig:\n  layout: pele\n---\nflowchart TD\nA[Solo]\n");
    assert_eq!(layout.nodes.len(), 1);
    assert!(layout.edges.is_empty());
    assert_bounds_contain_nodes(&layout);
}

#[test]
fn pele_resolution_is_family_scoped() {
    use merman_model::config::CompatibilityPolicy;
    use merman_model::presentation::FrozenPresentationConfigParts;
    use serde_json::json;

    let config = |requested: &str, policy: CompatibilityPolicy| {
        let parts =
            FrozenPresentationConfigParts::new(merman_model::MermaidConfig::from_value(json!({
                "layout": requested
            })))
            .with_compatibility_policy(policy);
        PresentationConfig::try_from_frozen_parts_controlled(
            parts,
            &merman_model::resources::InputResourcePolicy::default(),
            &merman_model::OperationControl::new(),
        )
        .unwrap()
        .unwrap()
    };

    for policy in [
        CompatibilityPolicy::Mermaid12,
        CompatibilityPolicy::Mermaid13,
    ] {
        let resolved = crate::layout_backend::resolve(
            DiagramFamilyId::FLOWCHART,
            "flowchart",
            &config("pele", policy),
        );
        assert!(
            matches!(
                resolved,
                Ok(crate::layout_backend::GraphLayoutBackend::Pele)
            ),
            "flowchart resolves pele under {policy:?}: {resolved:?}"
        );
    }

    // `flowchart-elk` is a Flowchart family member without Pele support.
    let resolved = crate::layout_backend::resolve(
        DiagramFamilyId::FLOWCHART,
        "flowchart-elk",
        &config("pele", CompatibilityPolicy::Mermaid12),
    );
    assert!(
        matches!(
            resolved,
            Err(Error::UnsupportedLayoutBackend {
                backend: "pele",
                ..
            })
        ),
        "flowchart-elk rejects pele: {resolved:?}"
    );
}
