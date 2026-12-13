# Infill for SolidCraft

A SolidCraft plugin that models slicer infill as real geometry. Pick a body, click **Infill** on
the Model ribbon, and the body becomes walls, top and bottom skins and an infill pattern of the
density you ask for. Up to eight zones, each one side of a base plane (XY, XZ, YZ) or of a flat
face of the part, with an offset, get their own pattern and density or wall spacing, for example
dense around screw bosses and light in the field. The dialog is in German.

![Housing lid in SolidCraft: honeycomb 15 % in the field, grid 50 % at the ends, 54 % less material](docs/live_lid_section.png)

![Built from the German dialog in SolidCraft: grid 20 % in the field, honeycomb 40 % right of the YZ plane at x = 20](docs/live_zones_section.png)

<img src="docs/live_dialog_zones.png" alt="The dialog: + Zone 2 adds a zone, + Zone 3 below it the next" width="300"> <img src="docs/live_dialog.png" alt="Pattern gallery with concentric and 3D honeycomb" width="300">

Slice the result with **0 % infill** and the walls as modelled: the slicer then prints exactly
what is in the model.

## What it makes

| Setting (dialog) | Meaning |
|---|---|
| Körper | the body to fill (takes the current selection) |
| Nur diese Features | fill only the geometry these features made, e.g. `Boss`; the rest stays solid |
| Muster, Füllgrad %, Winkel ° | grid, honeycomb, triangles, stars (tri-hexagon), aligned rectilinear, cubic, lateral lattice, concentric and 3D honeycomb (approximated), each with a picture |
| oder Wandabstand mm | 0: spacing from the density; otherwise this spacing, and the density is only reported |
| Linienbreite, Schichthöhe, Wandlinien, Deck-/Bodenschichten | wall = loops × line width, skins = layers × layer height; plain number fields, no upper limit |
| + Zone 2 hinzufügen | adds a zone with its own section; at its end + Zone 3 adds the next, up to zone 8. Unticking removes it. Zone 1 is the main setting |
| Zone k: Trennen an, Fläche, Versatz mm | XY, XZ or YZ plane at the offset, or a flat face of the part moved by the offset along its normal |
| Zone k: Zone liegt auf | the plus side (+X/+Y/+Z, whichever the normal is closest to) or the minus side |
| Zone k: Muster, Füllgrad, Wandabstand | the settings of that zone; a later zone overrides the earlier ones where they overlap |
| Füllgrad am echten Teil abgleichen | corrects the spacing until the measured fill meets the density (default on) |

Everything is ordinary SolidCraft features in one timeline folder, `Infill: <body>`. The settings
are design parameters (`inf1_line_width`, `inf1_density1`, …): change one and the infill
rebuilds. Running the command again on another body uses `inf2_`, and so on.

Densities are exact area fractions of the zone's cross-section (`φ = 1 − (s/(s+w))²` for
honeycomb, the matching formulas for the line patterns). Measured fill after matching is within
1 point of the target in the tests.

## Install

1. Get `infill.zip` (the release asset, or build it, see below).
2. In SolidCraft: **Settings › Plugins › Install plugin…**, pick the zip and confirm. The
   **Infill** button appears on the Model ribbon.

## Scripts and agents

In the app the plugin is the **Infill** button. Scripts and agents run it with `plugin.run`, on
the installed folder (`%LOCALAPPDATA%\SolidCraft\plugins\infill`) or on the package folder or zip:

```powershell
solidcraft-cli exec plugin.inspect '{"path":"C:/path/to/infill"}'   # gives "approval"
```

```json
{"commands": [
  {"command": "plugin.run", "params": {"path": "C:/path/to/infill", "approval": "<from plugin.inspect>",
    "entry": "infill", "params": {"body": [{"type": "body", "name": "Body1"}], "pattern": "grid", "density": 20}}},
  {"command": "inspect.measure", "params": {}}]}
```

`solidcraft-cli run script.json --in part.sc --save out.sc --results --json-out reply.json`.
`tests/*.json` are `plugin test` cases (`entry`, `design`, `params`, `expect`); their `params` are complete examples for the body `Teil` of `tests/plate_with_boss.sc`.

| Key | Default | Value |
|---|---|---|
| `body` | (required) | `[{"type":"body","name":"Body1"}]` |
| `features` | `""` | timeline feature names, comma-separated |
| `pattern` | `grid` | `grid`, `honeycomb`, `triangles`, `stars`, `aligned`, `cubic`, `lateral`, `concentric`, `honeycomb3d` |
| `density`, `spacing` | `20`, `0` | percent; wall spacing in mm, 0 = from the density |
| `angle` | `0` | degrees |
| `line_width`, `layer_height` | `0.45`, `0.2` | mm |
| `wall_loops`, `top_layers`, `bottom_layers` | `3`, `4`, `4` | whole numbers; 0 leaves that skin out |
| `z2_on` … `z8_on` | `false` | switch zones on in order; or give `zone_count` (1 to 8) instead |
| `z<k>_cut` | `xy` | `xy`, `xz`, `yz` or `face` (k = 2 to 8) |
| `z<k>_face` | none | `[{"type":"face","body":"Body1","index":N,"point":[x,y,z]}]`, a flat face (`model.faces` lists indices) |
| `z<k>_offset` | `10·(k−1)` | mm: the plane's position, or the distance from the face |
| `z<k>_side` | `plus` | `plus` or `minus` |
| `z<k>_pattern`, `z<k>_density`, `z<k>_spacing` | `honeycomb`, `40`, `0` | as for zone 1 |
| `calibrate` | `true` | match real fill to the density |
| `infill_lines` | `2` | script only: infill wall width = lines × line width |

Limits: density 2 to 90 % (stars and cubic reach at most 74 %, 3D honeycomb 80 %).

`plugin.run` answers `{"result": …, "usage": …}`. The result: `body`, `zones` (each with `zone`,
`pattern`, `density_target` and `density_real` as fractions, `spacing_mm`, `pieces`, `core_mm3`),
`volume_before_mm3`, `volume_after_mm3`, `closed`, `extra_bodies` (empty when all is well),
`notices` (for example a zone plane that misses the part, or a curved face), `parameters` (the prefix).
The design parameters to edit later: `infN_line_width`, `infN_layer_height`, `infN_wall_loops`,
`infN_top_layers`, `infN_bottom_layers`, `infN_infill_lines`, `infN_alpha` (lateral tilt, 45°) and
`infN_density<k>` per zone, a fraction (0.25). Derived from them: `infN_w` (infill wall width) and
`infN_space<k>` (wall spacing; a number when set by hand). `density_real` is measured during the run; after an edit, measure
the body.

A run takes from about twenty seconds (one zone, small part) to ten minutes or more (two or three zones
on a 120 × 80 mm lid); a rebuild after a parameter change takes one to two and a half minutes.
The time is SolidCraft's booleans. Each zone's infill is built as one body inside the zone (the
lattice tied to a 0.05 mm skin) and only then joined to the part, so edits that change how many
pieces a pattern makes rebuild without stray bodies.

## Limits

- Cubic and lateral lattices tilt their walls; the others are upright. 3D honeycomb is an
  approximation built from slabs one cell high, every other one shifted half a cell, so each slab's
  walls stand on the crossings of the one below.
- Gyroid is not in this version: sine walls built from SolidCraft features made the booleans too
  slow (minutes per zone) and unreliable.
- Concentric rings follow the zone's outline, at most six; their count is laid out once, so they
  are not calibrated (the real fill is reported).
- Zones split at flat faces only; a curved face is reported and its zone left out. SolidCraft's
  plugin forms cannot pick origin planes, so base planes are chosen from a list.
- `Nur diese Features` copies the features as new bodies. Their inputs are copied as expressions,
  so they follow parameters, but not later edits typed into the original feature: run the command
  again after such an edit.
- A plugin run may call at most 256 SolidCraft commands (`host_calls`): about 25 per zone piece,
  more for concentric. Eight zones with heavy patterns can reach that.
- Honeycomb uses `solid.cell_grid`, which stops at 1000 cells: for big parts at low density use a
  line pattern.

## Build from source

Rust with the `wasm32-unknown-unknown` target and `wasm-tools`:

```powershell
rustup target add wasm32-unknown-unknown
cargo install wasm-tools --locked
./build.ps1
```

`build.ps1` compiles `infill-src`, wraps it as a component into `infill/infill.wasm`, runs
`solidcraft-cli plugin check` and `plugin test --require-cases` (four cases on
`tests/plate_with_boss.sc`) and writes `infill.zip`.

## License

MIT, see [LICENSE](LICENSE).
