# Infill for SolidCraft

A SolidCraft plugin that models slicer infill as real geometry. Pick a body, click **Infill** on
the Model ribbon, and the body becomes walls, top and bottom skins and an infill pattern of the
density you ask for. The core can be split at flat faces or axis planes into zones with their own
pattern and density, for example dense around screw bosses and light in the field.

![Housing lid in SolidCraft: honeycomb 15 % in the field, grid 50 % at the ends, 54 % less material](docs/live_lid_section.png)

![Two zones split at a face: stars 40 % and triangles 25 %](docs/zones_split_face.png)

Slice the result with **0 % infill** and the walls as modelled: the slicer then prints exactly
what is in the model.

## What it makes

| Setting | Meaning |
|---|---|
| Body | the body to fill (takes the current selection) |
| Only these features | fill only the geometry these features made, e.g. `Boss`; the rest stays solid |
| Pattern, Density %, Infill angle | honeycomb, grid, triangles, stars (tri-hexagon), aligned rectilinear, cubic, lateral lattice |
| Lines per infill wall | infill wall width = lines × line width |
| Line width, Layer height, Wall loops, Top/Bottom layers | wall = loops × line width, skins = layers × layer height; the choice lists show a picture of each setting |
| Split at faces / planes | flat faces (their planes) and axis planes such as `x=10; z=5` cut the core into zones |
| Second zone at, pattern, density | the zone next to each picked face gets the second settings |
| Zones as JSON | any number of zones: `[{"point":[x,y,z],"pattern":"grid","density":30}]`, the zone nearest each point |
| Match density to the real zone | corrects the spacing until the measured fill meets the density (default on) |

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
| `pattern` | `grid` | `honeycomb`, `grid`, `triangles`, `stars`, `aligned`, `cubic`, `lateral` |
| `density` | `20` | percent |
| `angle` | `0` | degrees |
| `infill_lines` | `2` | lines per infill wall, 1 to 4 (a number, or the text `"2"` the dialog sends) |
| `line_width`, `layer_height` | `0.45`, `0.2` | mm |
| `wall_loops`, `top_layers`, `bottom_layers` | `3`, `4`, `4` | counts (walls 0 to 6, layers 0 to 8; number or text); 0 leaves that skin out |
| `split_faces` | none | `[{"type":"face","body":"Body1","index":N,"point":[x,y,z]}]`, flat faces (`model.faces` lists indices) |
| `split_planes` | `""` | `x=10; z=5`, separated by `;` |
| `zone_faces` | none | face picks as above; every zone next to one gets the second settings |
| `zone_pattern`, `zone_density` | `honeycomb`, `60` | |
| `regions` | `""` | JSON text: `[{"point":[x,y,z],"pattern":"stars","density":40,"angle":0}]`; each entry sets the zone nearest its point |
| `calibrate` | `true` | match real fill to the density |
| `lateral_angle` | `45` | degrees, tilt of the lateral lattice |

Limits: density 2 to 90 % (stars and cubic reach at most 74 %), `infill_lines` 1 to 4,
`lateral_angle` 10 to 70. A zone no picked face or region point names gets the main settings.

`plugin.run` answers `{"result": …, "usage": …}`. The result: `body`, `zones` (each with `zone`,
`pattern`, `density_target` and `density_real` as fractions, `core_mm3`),
`volume_before_mm3`, `volume_after_mm3`, `closed`, `extra_bodies` (empty when all is well),
`notices` (for example a split plane that misses the part), `parameters` (the prefix).
The design parameters to edit later: `infN_line_width`, `infN_layer_height`, `infN_wall_loops`,
`infN_top_layers`, `infN_bottom_layers`, `infN_infill_lines`, `infN_alpha` (lateral tilt) and
`infN_density<i>` per zone, a fraction (0.25). Derived from them: `infN_w` (infill wall width) and
`infN_space<i>` (wall spacing). `density_real` is measured during the run; after an edit, measure
the body.

A run takes from about twenty seconds (one zone, small part) to five or six minutes (three zones
on a 120 × 80 mm lid); a rebuild after a parameter change takes one to two and a half minutes.
The time is SolidCraft's booleans. Each zone's infill is built as one body inside the zone (the
lattice tied to a 0.05 mm skin) and only then joined to the part, so edits that change how many
pieces a pattern makes rebuild without stray bodies.

## Limits

- Cubic and lateral lattices tilt their walls; the others are upright prisms. Gyroid and 3D
  honeycomb are not in this version.
- `Only these features` copies the features as new bodies. Their inputs are copied as
  expressions, so they follow parameters, but not later edits typed into the original feature:
  run the command again after such an edit.
- At most 12 zones; a plugin run may call at most 256 SolidCraft commands (`host_calls`), about
  25 per zone.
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
`solidcraft-cli plugin check` and `plugin test --require-cases` (three cases on
`tests/plate_with_boss.sc`) and writes `infill.zip`.

## License

MIT, see [LICENSE](LICENSE).
