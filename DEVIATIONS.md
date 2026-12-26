# Deviations from vanilla merman

This fork adds a Pele layout engine and fixes compact SVG output for mobile
renderers. Everything below lists what changed and why. Vanilla merman has
none of this; all of it is opt-in or output-compatible, so upstream behavior
is unchanged unless you turn these on.

## Pele layout engine (`layout: pele`)

- **What:** A full Rust port of [Pele](https://github.com/obsidianmd/pele)'s
  layout engine (the Sugiyama-style layout Obsidian uses) in a new crate,
  `merman-layout-pele`. Flowchart and Agentflow accept `layout: pele` in
  frontmatter, `--layout pele` in the CLI, and `LayoutBackend::Pele` in the
  builder API. Off by default behind the Cargo feature `layout-pele`.
- **Why:** We want diagrams to lay out exactly like Pele does on the web.
  Coordinates are verified bit-for-bit against Pele 1.13.0 with ~200
  generated test fixtures.

## Compact SVG renders Pele layouts

- **What:** The compact SVG emitter (NativeCompact) accepts Pele-laid-out
  flowcharts. Before, it only accepted dagre, elk, and shoal, so a themed
  Pele render silently fell back to the big parity format or failed.
- **Why:** Themes pick NativeCompact automatically, and we need small SVG
  for mobile.

## Pele-style corner smoothing in compact SVG

- **What:** Pele rounds the corners of its routes when it draws them
  (S-curves, wide cubic turns, quadratic corners on stepped routes). Compact
  output now does the same. Verified against Pele's own `routePath` with 52
  generated fixtures.
- **Why:** Vanilla emitted sharp polylines, so mobile renders had sharp
  corners while web Pele showed smooth ones. This also fixes themed Pele
  renders whose theme sets a step-style curve: they used to fall back to
  parity SVG silently.

## Compact SVG that mobile renderers can draw

SVGView (SwiftUI) and androidsvg (Coil on Android) skip several SVG
features. The compact writer now avoids them:

- **Absolute text position.** `dy` offsets are folded into `y`, and the
  default baseline attributes are dropped.
  *Why: SVGView misplaces or drops text that uses them; labels sat too high.*
- **Anchored label groups.** A `<text>` wrapping a positioned `<tspan>`
  (edge labels) now carries its own x/y.
  *Why: SVGView 1.0.6 drops a positionless parent, so Yes/No labels vanished.*
- **No multi-run tspans.** Multi-line text (subgraph titles) is emitted as
  one anchored `<text>` per line.
  *Why: SVGView ignores tspan positions and stacked every line in one spot.*
- **Optional inline arrowheads** (`SvgRenderOptions::inline_markers` or CLI
  `--inline-markers`). Arrowheads are painted as plain triangle paths
  instead of `<marker>` references.
  *Why: SVGView tilts markers on curves instead of following the line; with
  this on, there is nothing it can get wrong. Placement matches the SVG
  marker rules, so other renderers draw the same picture.*

All of these render pixel-identical in browsers; they only change how the
SVG is written.

## Opaque label backgrounds on Pele/dagre compact routes

- **What:** Flowchart edge labels paint a solid background plate instead of
  a see-through one.
- **Why:** The cutouts that hide the edge line under a label only exist for
  the shoal engine, so on Pele the line showed through the label. The solid
  plate hides it the same way, and labels look like the ones in state
  diagrams.

## Attribution

- **What:** Pele (MIT, kepano) is listed in `THIRD_PARTY_COMPONENTS.json`
  with its license.
- **Why:** The layout port is a translation of Pele's source.

## Known gaps (on purpose)

- Swimlane/class/state/ER/C4 diagrams do not use the Pele backend yet;
  flowchart and agentflow only.
- Arrowhead shape stays mermaid's classic style (wider, with an outline),
  not Pele's slimmer triangle, so dagre output still matches mermaid.
- Pele's `sideReach` lead-shifting is not ported, so a turn right next to a
  shared marker can sit a few pixels off from web Pele.
