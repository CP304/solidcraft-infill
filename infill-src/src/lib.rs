//! Infill: a SolidCraft command plugin that models slicer infill as real geometry.
//!
//! The body (or the geometry of chosen features) keeps `wall_loops * line_width` of wall all round
//! and `top/bottom_layers * layer_height` of solid skin; the core inside is filled with a pattern
//! of the chosen density. The core can be split at flat faces or axis planes into zones with their
//! own pattern and density. Everything is ordinary SolidCraft features in one timeline folder, and
//! the slicer settings are design parameters (`infN_*`), so the infill follows later edits.

wit_bindgen::generate!({ path: "wit", world: "command-plugin" });

use craft::plugin::commands;
use craft::plugin::types::{FieldFailure, PluginError};
use exports::craft::plugin::entry::Guest;
use serde_json::{Value, json};

struct Plugin;

fn invalid(field: &str, reason: impl ToString) -> PluginError {
    PluginError::InvalidInput(FieldFailure { field: field.into(), reason: reason.to_string() })
}

fn run(cmd: &str, args: Value) -> Result<Value, PluginError> {
    let r = commands::run(cmd, &args.to_string())?;
    serde_json::from_str(&r).map_err(|e| invalid("reply", format!("{cmd}: {e}")))
}

#[derive(Clone, Debug)]
struct Body {
    name: String,
    min: [f64; 3],
    max: [f64; 3],
    volume: f64,
    closed: bool,
}

fn measure() -> Result<Vec<Body>, PluginError> {
    let r = run("inspect.measure", json!({}))?;
    let p = |v: &Value| -> [f64; 3] { [v[0].as_f64().unwrap_or(0.0), v[1].as_f64().unwrap_or(0.0), v[2].as_f64().unwrap_or(0.0)] };
    Ok(r["bodies"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|b| Body {
                    name: b["name"].as_str().unwrap_or("").to_string(),
                    min: p(&b["bbox"]["min"]),
                    max: p(&b["bbox"]["max"]),
                    volume: b["volume_mm3"].as_f64().unwrap_or(0.0),
                    closed: b["closed"].as_bool().unwrap_or(true),
                })
                .collect()
        })
        .unwrap_or_default())
}

// ---------------------------------------------------------------- patterns

const PATTERNS: [&str; 9] =
    ["honeycomb", "grid", "triangles", "stars", "aligned", "cubic", "lateral", "concentric", "honeycomb3d"];

/// Wall spacing (cell key width for honeycomb) from wall width W and density PHI (area fraction).
fn spacing(p: &str) -> &'static str {
    match p {
        "honeycomb" => "W*sqrt(1-PHI)/(1-sqrt(1-PHI))",
        "honeycomb3d" => "W/(1-(1-PHI)^(1/3))", // cube edge of the lattice; walls W between truncated octahedra
        "grid" | "lateral" => "W/(1-sqrt(1-PHI))",
        "triangles" => "1.5*W/(1-sqrt(1-PHI))",
        "stars" | "cubic" => "6*W/(3-sqrt(9-12*PHI))",
        _ => "W/PHI",             // aligned, concentric
    }
}

/// The same formulas as numbers, for what is laid out once at build time (slab and ring counts).
fn spacing_mm(p: &str, w: f64, phi: f64) -> f64 {
    let q = (1.0 - phi).sqrt();
    match p {
        "honeycomb" => w * q / (1.0 - q),
        "honeycomb3d" => octa_spacing(w, phi),
        "grid" | "lateral" => w / (1.0 - q),
        "triangles" => 1.5 * w / (1.0 - q),
        "stars" | "cubic" => 6.0 * w / (3.0 - (9.0 - 12.0 * phi).sqrt()),
        _ => w / phi,
    }
}

/// 3D honeycomb: solid fraction of the lattice with cube edge `a` and walls `w`. The void is the cube of
/// half side c = (a - w)/2 trimmed by |x|+|y|+|z| <= d, d = 3a/4 - w*sqrt(3)/2: eight corner tetrahedra
/// (legs e = 3c - d) come off, and where they overlap along an edge (2c > d) that part is added back.
/// Two voids per cube a³.
fn octa_density(a: f64, w: f64) -> f64 {
    let c = (a - w) / 2.0;
    let d = 0.75 * a - w * 3f64.sqrt() / 2.0;
    let e = (3.0 * c - d).max(0.0);
    let g = (2.0 * c - d).max(0.0);
    let void = 8.0 * c.powi(3) - 4.0 / 3.0 * e.powi(3) + 4.0 * g.powi(3);
    1.0 - 2.0 * void / a.powi(3)
}

/// The cube edge that gives the solid fraction `phi` (bisection; the fraction falls as the cells grow).
fn octa_spacing(w: f64, phi: f64) -> f64 {
    let (mut lo, mut hi) = (w * 1.2, w * 400.0);
    for _ in 0..80 {
        let m = (lo + hi) / 2.0;
        if octa_density(m, w) > phi { lo = m } else { hi = m }
    }
    (lo + hi) / 2.0
}

/// Wall families: (direction in degrees, offset in spacings, tilt: 0 upright, ±1 cubic, ±2 lateral).
fn families(p: &str) -> Vec<(f64, f64, i32)> {
    match p {
        "grid" => vec![(45.0, 0.0, 0), (135.0, 0.0, 0)],
        "triangles" => vec![(0.0, 0.0, 0), (60.0, 0.0, 0), (120.0, 0.0, 0)],
        "stars" => vec![(0.0, 0.0, 0), (60.0, 0.0, 0), (120.0, 0.5, 0)],
        "cubic" => vec![(0.0, 0.0, 1), (60.0, 0.0, -1), (120.0, 0.0, 1)],
        "lateral" => vec![(0.0, 0.0, 2), (0.0, 0.0, -2)],
        _ => vec![(0.0, 0.0, 0)],
    }
}

fn max_density(p: &str) -> f64 {
    match p {
        "stars" | "cubic" => 0.74,
        "honeycomb3d" => 0.8,
        _ => 0.9,
    }
}

#[derive(Clone, Debug)]
struct Zone {
    pattern: String,
    target: f64, // fraction
    input: f64,  // fraction fed to the spacing formula
    angle: f64,
    space: f64, // wall spacing in mm set by hand; 0: from the density
}

impl Zone {
    /// Calibrated against the real zone? Not with a spacing set by hand, nor concentric rings (their count
    /// is laid out once, a larger spacing would push the inner rings past the middle).
    fn tunable(&self) -> bool {
        // 3D honeycomb: its cells are counted out once, and its density follows exactly from the cell geometry
        self.space <= 0.0 && self.pattern != "concentric" && self.pattern != "honeycomb3d"
    }
}

/// A further zone: the side of a plane, overriding the zones before it.
struct Cut {
    k: usize, // zone number, 2..
    o: [f64; 3],
    n: [f64; 3],
    plus: bool,
    zone: Zone,
}

// ---------------------------------------------------------------- the operation

struct Op {
    pre: String,
    features: Vec<String>,
    stop: String,    // debugging: stop before the feature of this name and keep what is built
    est: Vec<f64>,   // spacing per zone number in mm, as laid out at build time
    w_est: f64,      // infill wall width in mm
    sketches: Vec<String>, // sketch ids, grouped in the browser at the end
    lang: String,          // feature names: "en" or "de" (LANG, or `lang` in a script)
}

const STOP: &str = "__stop__";

/// Language of the feature names, fixed when the package is built (INFILL_LANG=de for the German one).
const LANG: &str = match option_env!("INFILL_LANG") { Some(l) => l, None => "en" };

impl Op {
    fn p(&self, n: &str) -> String {
        format!("{}{}", self.pre, n)
    }

    /// The name a feature shows in the browser and the timeline: `inf1_Walls2_0` → `Infill 1 Walls 2.0`.
    fn de(&self, n: &str) -> String {
        let Some(rest) = n.strip_prefix(&self.pre) else { return n.to_string() };
        let tag = self.pre.trim_start_matches("inf").trim_end_matches('_');
        let i = rest.find(|c: char| c.is_ascii_digit() || c == '_').unwrap_or(rest.len());
        let (stem, tail) = rest.split_at(i);
        let word = if self.lang == "de" { match stem {
            "CoreCopy" => "Kern", "Shell" | "WallCopy" => "Wandkörper", "Walls" => "Wände", "Inner" => "Innenraum",
            "TopCopy" => "Deckel versetzt", "TopSkin" => "Deckschichten", "BottomCopy" => "Boden versetzt",
            "BottomSkin" => "Bodenschichten", "Block" => "Block", "Field" => "Feld", "Cells" => "Waben",
            "Family" => "Wandschar", "RingSkin" => "Ringhaut", "RingOut" => "Ring außen", "RingIn" => "Ring innen",
            "Ring" => "Ring", "RingJoin" => "Ringe verbinden", "ClipBox" => "Zuschnitt", "ClipLattice" => "Gitter zuschneiden",
            "RegionJoin" => "Bereich verbinden", "Region" => "Bereich", "Split" => "Zone trennen", "ZoneSkin" => "Zonenhaut",
            "ZoneCopy" => "Zone", "SkinCopy" => "Zonenhaut Kopie", "Tie" => "Anbinden", "Infill" => "Füllung", "Hollow" => "Aushöhlen",
            "Fill" => "Füllen", "Cell" => "Zelle", "Facet" => "Facette", "Trim" => "Zelle schneiden", "Bcc" => "Zelle versetzt",
            "Stack" => "Zellen stapeln", "Spread" => "Zellen verteilen", "Voids" => "Hohlräume",
            other => other,
        } } else {match stem {
            "CoreCopy" => "Core", "Shell" | "WallCopy" => "Wall body", "Walls" => "Walls", "Inner" => "Inside",
            "TopCopy" => "Top offset", "TopSkin" => "Top skin", "BottomCopy" => "Bottom offset",
            "BottomSkin" => "Bottom skin", "Block" => "Block", "Field" => "Field", "Cells" => "Cells",
            "Family" => "Wall family", "RingSkin" => "Ring skin", "RingOut" => "Ring outer", "RingIn" => "Ring inner",
            "Ring" => "Ring", "RingJoin" => "Join rings", "ClipBox" => "Clip box", "ClipLattice" => "Clip lattice",
            "RegionJoin" => "Join region", "Region" => "Region", "Split" => "Split zone", "ZoneSkin" => "Zone skin",
            "ZoneCopy" => "Zone", "SkinCopy" => "Zone skin copy", "Tie" => "Tie", "Infill" => "Fill", "Hollow" => "Hollow",
            "Fill" => "Join fill", "Cell" => "Cell", "Facet" => "Facet", "Trim" => "Trim cell", "Bcc" => "Cell offset",
            "Stack" => "Stack cells", "Spread" => "Spread cells", "Voids" => "Voids",
            other => other,
        } };
        let tail = tail.trim_start_matches('_').replace('_', ".");
        if tail.is_empty() { format!("Infill {tag} {word}") } else { format!("Infill {tag} {word} {tail}") }
    }

    fn feat(&mut self, cmd: &str, mut args: Value) -> Result<Value, PluginError> {
        let raw = args["name"].as_str().unwrap_or("").to_string();
        if !self.stop.is_empty() && raw == self.stop {
            return Err(invalid(STOP, raw));
        }
        let n = self.de(&raw);
        if !n.is_empty() {
            args["name"] = json!(n);
            self.features.push(n.clone());
        }
        let r = run(cmd, args).map_err(|e| match e {
            PluginError::InvalidInput(f) => PluginError::InvalidInput(f),
            other => invalid("infill", format!("feature `{n}` ({cmd}) failed: {other:?}")),
        })?;
        if cmd == "sketch.create" {
            if let Some(id) = r["sketch"].as_i64() {
                self.sketches.push(id.to_string());
            }
        }
        Ok(r)
    }

    fn param(&self, name: &str, expr: &str, unitless: bool) -> Result<(), PluginError> {
        let mut a = json!({"name": self.p(name), "expression": expr});
        if unitless {
            a["unit"] = json!("");
        }
        run("parameters.add", a).map(|_| ())
    }

    fn copy(&mut self, body: &str, to: &str, dz: &str, feature: &str) -> Result<(), PluginError> {
        self.feat("solid.move", json!({"bodies": [body], "copy": true, "translate": [0, 0, dz],
                                       "body_name": to, "name": self.p(feature)}))?;
        Ok(())
    }

    /// The core of `body`: inside the walls and between the top and bottom skins.
    fn core(&mut self, body: &str, core: &str, walls: bool, top: bool, bottom: bool) -> Result<(), PluginError> {
        let (shell, t, b) = (self.p("Shell"), self.p("Top"), self.p("Bottom"));
        self.copy(body, core, "0 mm", "CoreCopy")?;
        if walls {
            self.copy(body, &shell, "0 mm", "WallCopy")?;
            let th = format!("{0}wall_loops*{0}line_width", self.pre);
            self.feat("solid.shell", json!({"faces": [], "body": shell, "thickness": th, "direction": "inside",
                                            "name": self.p("Walls")}))?;
            self.feat("solid.combine", json!({"target": core, "tools": [shell], "operation": "cut", "name": self.p("Inner")}))?;
        }
        if top {
            self.copy(body, &t, &format!("-{0}top_layers*{0}layer_height", self.pre), "TopCopy")?;
            self.feat("solid.combine", json!({"target": core, "tools": [t], "operation": "intersect", "name": self.p("TopSkin")}))?;
        }
        if bottom {
            self.copy(body, &b, &format!("{0}bottom_layers*{0}layer_height", self.pre), "BottomCopy")?;
            self.feat("solid.combine", json!({"target": core, "tools": [b], "operation": "intersect", "name": self.p("BottomSkin")}))?;
        }
        Ok(())
    }

    /// A box 1 mm larger than the zone all round, `h` high, as the new body `g`.
    fn block(&mut self, u: usize, g: &str, b: &Body) -> Result<(), PluginError> {
        let (x0, y0, z0, x1, y1, z1) = (b.min[0], b.min[1], b.min[2], b.max[0], b.max[1], b.max[2]);
        self.feat("solid.box", json!({"length": r4(x1 - x0 + 2.0), "width": r4(y1 - y0 + 2.0), "height": r4(z1 - z0 + 2.0),
            "center": [r4((x0 + x1) / 2.0), r4((y0 + y1) / 2.0), r4((z0 + z1) / 2.0)], "operation": "new", "body_name": g,
            "name": self.p(&format!("Block{u}"))}))?;
        Ok(())
    }

    /// Hexagon cells cut into `g` from height `zb` up by `depth`, the grid moved by `shift` along x.
    fn cells(&mut self, u: usize, j: usize, z: &Zone, k: usize, b: &Body, zb: f64, depth: f64, shift: f64, g: &str) -> Result<(), PluginError> {
        let (cx, cy) = ((b.min[0] + b.max[0]) / 2.0, (b.min[1] + b.max[1]) / 2.0);
        let (bx, by) = (b.max[0] - b.min[0] + 2.0, b.max[1] - b.min[1] + 2.0);
        let sk = self.de(&self.p(&format!("Field{u}_{j}")));
        self.feat("sketch.create", json!({"plane": "XY", "offset": r4(zb), "name": sk}))?;
        run("sketch.rectangle.center", json!({"center": [r4(cx), r4(cy)], "corner": [r4(cx + bx / 2.0), r4(cy + by / 2.0)]}))?;
        run("sketch.finish", json!({}))?;
        let (a, w) = (self.p(&format!("space{k}")), self.p("w"));
        self.feat("solid.cell_grid", json!({"sketch": sk, "shape": "hexagon", "size": a, "web": w, "depth": r4(depth),
            "clip": "free", "angle": format!("{} deg", z.angle), "anchor": [r4(cx + shift), r4(cy), r4(zb)],
            "targets": [g], "name": self.p(&format!("Cells{u}_{j}"))}))?;
        Ok(())
    }

    /// The pattern of piece `u` (zone number `k`) as ONE body reaching past the piece on every side.
    fn lattice(&mut self, u: usize, k: usize, z: &Zone, b: &Body, piece: &str) -> Result<String, PluginError> {
        let (x0, y0, z0) = (b.min[0], b.min[1], b.min[2]);
        let (x1, y1, z1) = (b.max[0], b.max[1], b.max[2]);
        let (cx, cy, zm) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, (z0 + z1) / 2.0);
        let r = ((x1 - x0).hypot(y1 - y0)) / 2.0 + 2.0;
        let h = (z1 - z0) + 2.0;
        let a = self.p(&format!("space{k}"));
        let w = self.p("w");
        let g = self.p(&format!("Lattice{u}"));
        match z.pattern.as_str() {
            "honeycomb" => {
                // cells only where the zone is; the uncut top 0.5 mm (depth stops short) keeps the web one body
                self.block(u, &g, b)?;
                self.cells(u, 0, z, k, b, z0 - 1.0, z1 + 0.5 - (z0 - 1.0), 0.0, &g)?;
                return Ok(g);
            }
            "honeycomb3d" => {
                self.block(u, &g, b)?;
                self.octahedra(u, k, b, &g)?;
                return Ok(g);
            }
            "concentric" => return self.rings(u, k, b, piece),
            _ => {}
        }
        let (zb, zt) = (r4(z0 - 1.0 - zm), r4(z1 + 1.0 - zm)); // sketch y = world z - zm
        for (j, (th, off, tilt)) in families(&z.pattern).into_iter().enumerate() {
            let t = (th + z.angle).to_radians();
            let xd = [r12(-t.sin()), r12(t.cos()), 0.0];
            // tilted walls lean tan*h/2 either way over the zone's height: the wall count must cover that,
            // the extrusion (across the walls' plane) need not
            let lean = match tilt { 1 | -1 => 0.7072, 2 | -2 => 1.0, _ => 0.0 } * h / 2.0;
            let rk = if tilt != 0 { format!("({:.4} mm + {:.4} mm)", r, lean + 1.0) } else { format!("{:.4} mm", r) };
            let tan = match tilt {
                1 => "1/sqrt(2)".to_string(),
                -1 => "-1/sqrt(2)".to_string(),
                2 => format!("tan({}alpha)", self.pre),
                -2 => format!("-tan({}alpha)", self.pre),
                _ => "0".to_string(),
            };
            let x = |zz: f64, s: &str| format!("-ceil({rk}/{a})*{a} + {off}*{a} + ({tan})*({zz} mm) {s} {w}/2");
            let sk = self.de(&self.p(&format!("Family{u}_{j}")));
            self.feat("sketch.create", json!({"plane": {"origin": [r4(cx), r4(cy), r4(zm)], "x_dir": xd, "y_dir": [0, 0, 1]},
                                              "name": sk}))?;
            run("sketch.line", json!({"points": [[x(zb, "-"), format!("{zb} mm")], [x(zb, "+"), format!("{zb} mm")],
                                                 [x(zt, "+"), format!("{zt} mm")], [x(zt, "-"), format!("{zt} mm")]], "closed": true}))?;
            run("sketch.pattern.rectangular", json!({"entities": ["l1", "l2", "l3", "l4"],
                "count": format!("2*ceil({rk}/{a})+1"), "spacing": a, "dir": [1, 0]}))?;
            // a bar above the zone keeps the family one body; the intersection drops it again
            let e = format!("2*{rk} + {h:.4} mm");
            run("sketch.line", json!({"points": [[format!("-({e})"), format!("{} mm", zt - 0.5)], [e.clone(), format!("{} mm", zt - 0.5)],
                                                 [e.clone(), format!("{zt} mm")], [format!("-({e})"), format!("{zt} mm")]], "closed": true}))?;
            run("sketch.finish", json!({}))?;
            let mut ex = json!({"sketch": sk, "distance": format!("{:.4} mm", 2.0 * r), "direction": "symmetric",
                                "name": self.p(&format!("Walls{u}_{j}"))});
            if j == 0 {
                ex["operation"] = json!("new");
                ex["body_name"] = json!(g);
            } else {
                ex["operation"] = json!("join");
                ex["targets"] = json!([g]);
            }
            self.feat("solid.extrude", ex)?;
        }
        self.clip(u, g, b)
    }

    /// 3D honeycomb: the truncated octahedra of a body-centred cubic lattice (cube edge a), each the
    /// void of one cell, cut from `g`; between neighbours stays a wall w thick, square faces and hexagons
    /// alike, so the walls run through all three directions. One cell is built (a cube trimmed by four
    /// slabs across its body diagonals), patterned along the diagonal, up and across, and cut in one go.
    fn octahedra(&mut self, u: usize, k: usize, b: &Body, g: &str) -> Result<(), PluginError> {
        let (a, w) = (self.p(&format!("space{k}")), self.p("w"));
        let (cx, cy, z0) = ((b.min[0] + b.max[0]) / 2.0, (b.min[1] + b.max[1]) / 2.0, b.min[2]);
        // laid out once: 10 % spare cells, should the spacing parameter be made smaller by hand
        let est = self.est[k] * 0.9;
        let nx = (((b.max[0] - b.min[0]) / 2.0 + 1.5) / est).ceil() as usize;
        let ny = (((b.max[1] - b.min[1]) / 2.0 + 1.5) / est).ceil() as usize;
        let nz = ((b.max[2] - b.min[2] + 1.5) / est).ceil() as usize + 1;
        let cells = 2 * nz * (2 * nx + 1) * (2 * ny + 1);
        if cells > 6000 {
            return Err(invalid("density", format!("3D honeycomb: {cells} cells, too fine for this zone; lower the density or set a larger wall spacing")));
        }
        let v = self.p(&format!("Cell{u}"));
        let side = format!("{a} - {w}");
        self.feat("solid.box", json!({"length": side, "width": side, "height": side, "center": [r4(cx), r4(cy), r4(z0)],
            "operation": "new", "body_name": v, "name": self.p(&format!("Cell{u}"))}))?;
        let big = r4(self.est[k] * 3.0 + 5.0);
        for (i, (sa, sb)) in [(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)].iter().enumerate() {
            let sk = self.de(&self.p(&format!("Facet{u}_{i}")));
            self.feat("sketch.create", json!({"plane": {"origin": [r4(cx), r4(cy), r4(z0)], "x_dir": [-sb, *sa, 0.0],
                                                        "y_dir": [-sa, -sb, 2.0]}, "name": sk}))?;
            run("sketch.rectangle.center", json!({"center": [0, 0], "corner": [big, big]}))?;
            run("sketch.finish", json!({}))?;
            self.feat("solid.extrude", json!({"sketch": sk, "distance": format!("{a}*sqrt(3)/2 - {w}"), "direction": "symmetric",
                "operation": "intersect", "targets": [v], "name": self.p(&format!("Trim{u}_{i}"))}))?;
        }
        let mut all = vec![v.clone(), format!("{v}b1")];
        self.feat("solid.pattern.rectangular", json!({"bodies": [v], "dir1": [1, 1, 1], "count1": 2,
            "spacing1": format!("{a}*sqrt(3)/2"), "body_name_template": format!("{v}b{{i}}"), "name": self.p(&format!("Bcc{u}"))}))?;
        if nz > 1 {
            self.feat("solid.pattern.rectangular", json!({"bodies": all, "dir1": [0, 0, 1], "count1": nz, "spacing1": a,
                "body_name_template": format!("{v}z{{i}}"), "name": self.p(&format!("Stack{u}"))}))?;
            all.extend((1..=2 * (nz - 1)).map(|i| format!("{v}z{i}")));
        }
        let m = all.len();
        let copies = (2 * nx + 1) * (2 * ny + 1) - 1;
        self.feat("solid.pattern.rectangular", json!({"bodies": all, "dir1": [1, 0, 0], "count1": 2 * nx + 1, "spacing1": a,
            "alignment": "center", "dir2": [0, 1, 0], "count2": 2 * ny + 1, "spacing2": a, "alignment2": "center",
            "body_name_template": format!("{v}x{{i}}"), "name": self.p(&format!("Spread{u}"))}))?;
        all.extend((1..=m * copies).map(|i| format!("{v}x{i}")));
        self.feat("solid.combine", json!({"target": g, "tools": all, "operation": "cut", "name": self.p(&format!("Voids{u}"))}))?;
        Ok(())
    }

    /// Concentric: rings that follow the zone's outline, one spacing apart, upright over its whole height.
    /// Ring j = the piece scaled in x and y about its middle so its sides move in by j*a, minus the piece
    /// moved in by j*a + w: booleans only, so narrow spots and holes cannot make it fail (offsets would).
    /// The rings hang on a 0.05 mm skin of the piece; the final intersection trims them to the piece.
    fn rings(&mut self, u: usize, k: usize, b: &Body, piece: &str) -> Result<String, PluginError> {
        let (a, w, g) = (self.p(&format!("space{k}")), self.p("w"), self.p(&format!("Lattice{u}")));
        let (wx, wy) = (b.max[0] - b.min[0], b.max[1] - b.min[1]);
        let mid = [r4((b.min[0] + b.max[0]) / 2.0), r4((b.min[1] + b.max[1]) / 2.0), r4((b.min[2] + b.max[2]) / 2.0)];
        let n = (((wx.min(wy) / 2.0 - self.w_est - 0.5) / self.est[k]).floor() as i64).clamp(0, 6);
        if n == 0 {
            return Err(invalid("pattern", format!("concentric: zone {k} is narrower than two wall spacings; set a smaller spacing")));
        }
        self.copy(piece, &g, "0 mm", &format!("RingSkinCopy{u}"))?;
        self.feat("solid.shell", json!({"faces": [], "body": g, "thickness": "0.05 mm", "direction": "inside",
                                        "name": self.p(&format!("RingSkin{u}"))}))?;
        let f = |d: &str, s: f64| format!("(1 - 2*({d})/({s:.4} mm))");
        for j in 1..=n {
            let (ra, rb) = (self.p(&format!("RingA{u}_{j}")), self.p(&format!("RingB{u}_{j}")));
            let (da, db) = (format!("{j}*{a}"), format!("{j}*{a} + {w}"));
            self.copy(piece, &ra, "0 mm", &format!("RingCopyA{u}_{j}"))?;
            self.feat("solid.scale", json!({"bodies": [ra], "factors": [f(&da, wx), f(&da, wy), "1"], "origin": mid,
                                            "name": self.p(&format!("RingOut{u}_{j}"))}))?;
            self.copy(piece, &rb, "0 mm", &format!("RingCopyB{u}_{j}"))?;
            self.feat("solid.scale", json!({"bodies": [rb], "factors": [f(&db, wx), f(&db, wy), "1"], "origin": mid,
                                            "name": self.p(&format!("RingIn{u}_{j}"))}))?;
            self.feat("solid.combine", json!({"target": ra, "tools": [rb], "operation": "cut", "name": self.p(&format!("Ring{u}_{j}"))}))?;
            // a hole or a narrow spot can cut the ring into pieces (`<name> (2)`, ...): all of them join
            let parts: Vec<String> = measure()?.into_iter().map(|b| b.name)
                .filter(|n| *n == ra || n.starts_with(&format!("{ra} ("))).collect();
            self.feat("solid.combine", json!({"target": g, "tools": parts, "operation": "join", "name": self.p(&format!("RingJoin{u}_{j}"))}))?;
        }
        Ok(g)
    }

    /// Cut the lattice down to the zone's box (1 mm larger, full lattice height, so the bar that keeps it
    /// one body stays): booleans with the far smaller body are faster and much more robust.
    fn clip(&mut self, u: usize, g: String, b: &Body) -> Result<String, PluginError> {
        let c = self.p(&format!("Clip{u}"));
        self.feat("solid.box", json!({"length": r4(b.max[0] - b.min[0] + 2.0), "width": r4(b.max[1] - b.min[1] + 2.0),
            "height": r4(b.max[2] - b.min[2] + 2.0), "center": [r4((b.min[0] + b.max[0]) / 2.0), r4((b.min[1] + b.max[1]) / 2.0),
            r4((b.min[2] + b.max[2]) / 2.0)], "operation": "new", "body_name": c, "name": self.p(&format!("ClipBox{u}"))}))?;
        self.feat("solid.combine", json!({"target": g, "tools": [c], "operation": "intersect", "name": self.p(&format!("ClipLattice{u}"))}))?;
        Ok(g)
    }
}

fn r4(v: f64) -> f64 {
    (v * 1e4).round() / 1e4
}
fn r12(v: f64) -> f64 {
    (v * 1e12).round() / 1e12
}

fn num(p: &Value, k: &str, d: f64) -> f64 {
    // the dialog's picture lists send their choice as text ("3"), scripts a number
    p[k].as_f64().or_else(|| p[k].as_str().and_then(|t| t.trim().parse().ok())).unwrap_or(d)
}

fn pattern_of(p: &Value, k: &str, d: &str) -> Result<String, PluginError> {
    let s = p[k].as_str().unwrap_or(d).to_string();
    if PATTERNS.contains(&s.as_str()) { Ok(s) } else { Err(invalid(k, format!("unknown pattern `{s}`; use {}", PATTERNS.join(", ")))) }
}

fn pct(p: &Value, k: &str, d: f64) -> Result<f64, PluginError> {
    let v = num(p, k, d);
    if (1.0..=95.0).contains(&v) { Ok(v / 100.0) } else { Err(invalid(k, "density is in percent, 1 to 95")) }
}

fn point(v: &Value) -> Option<[f64; 3]> {
    Some([v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?])
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The zones 2..count (switches z2_on.. or zone_count): each the plus or minus side of a base plane or a flat face, moved by an offset.
fn cuts(p: &Value, base: &Zone, notices: &mut Vec<String>) -> Result<Vec<Cut>, PluginError> {
    // the dialog adds zones with the switches z2_on, z3_on, ... (each only shown while the one before is on);
    // scripts may give zone_count instead
    let count = if p.get("z2_on").is_some() {
        1 + (2..=8).take_while(|k| p[format!("z{k}_on")].as_bool().unwrap_or(false)).count()
    } else {
        num(p, "zone_count", 1.0).round().clamp(1.0, 8.0) as usize
    };
    let mut out = vec![];
    for k in 2..=count {
        let key = |s: &str| format!("z{k}_{s}");
        let off = num(p, &key("offset"), 0.0);
        let (o, n) = match p[key("cut")].as_str().unwrap_or("xy") {
            "xy" => ([0.0, 0.0, off], [0.0, 0.0, 1.0]),
            "xz" => ([0.0, off, 0.0], [0.0, 1.0, 0.0]),
            "yz" => ([off, 0.0, 0.0], [1.0, 0.0, 0.0]),
            "face" => {
                let f = if p[key("face")].is_array() { &p[key("face")][0] } else { &p[key("face")] };
                if f.is_null() {
                    notices.push(format!("zone {k}: no face picked, zone left out"));
                    continue;
                }
                let body = f["body"].as_str().ok_or_else(|| invalid(&key("face"), "a face without its body"))?;
                let idx = f["index"].as_u64().ok_or_else(|| invalid(&key("face"), "a face without its index"))?;
                let pt = point(&f["point"]).ok_or_else(|| invalid(&key("face"), "a face without a point"))?;
                let list = run("model.faces", json!({"body": body}))?;
                let face = list["faces"].as_array().and_then(|a| a.iter().find(|x| x["index"].as_u64() == Some(idx)))
                    .ok_or_else(|| invalid(&key("face"), format!("no face {idx} on {body}")))?;
                let Some(mut n) = point(&face["plane_normal"]) else {
                    notices.push(format!("zone {k}: the face is curved; zones split at flat faces only, zone left out"));
                    continue;
                };
                // plus side = towards +X/+Y/+Z, whichever the normal is closest to, as for the base planes
                let m = (0..3).max_by(|&i, &j| n[i].abs().total_cmp(&n[j].abs())).unwrap();
                if n[m] < 0.0 {
                    n = [-n[0], -n[1], -n[2]];
                }
                ([pt[0] + n[0] * off, pt[1] + n[1] * off, pt[2] + n[2] * off], n)
            }
            other => return Err(invalid(&key("cut"), format!("`{other}`: use face, xy, xz or yz"))),
        };
        let zone = Zone { pattern: pattern_of(p, &key("pattern"), "honeycomb")?, target: pct(p, &key("density"), 40.0)?,
                          input: 0.0, angle: base.angle, space: num(p, &key("spacing"), 0.0).max(0.0) };
        out.push(Cut { k, o, n, plus: p[key("side")].as_str().unwrap_or("plus") != "minus", zone });
    }
    Ok(out)
}

/// Signed distances of the box corners to the plane: (lowest, highest).
fn span(o: [f64; 3], n: [f64; 3], b: &Body) -> (f64, f64) {
    let (mut lo, mut hi) = (f64::MAX, f64::MIN);
    for c in 0..8 {
        let q = [if c & 1 == 0 { b.min[0] } else { b.max[0] }, if c & 2 == 0 { b.min[1] } else { b.max[1] },
                 if c & 4 == 0 { b.min[2] } else { b.max[2] }];
        let d = dot([q[0] - o[0], q[1] - o[1], q[2] - o[2]], n);
        lo = lo.min(d);
        hi = hi.max(d);
    }
    (lo, hi)
}

/// Which side of the plane a piece lies on (it lies wholly on one: it was split there or misses it).
/// The box decides unless the plane is oblique to it; then the face centre farthest from the plane does.
fn plus_side(piece: &str, b: &Body, o: [f64; 3], n: [f64; 3]) -> Result<bool, PluginError> {
    let (lo, hi) = span(o, n, b);
    if lo > -1e-3 {
        return Ok(true);
    }
    if hi < 1e-3 {
        return Ok(false);
    }
    let faces = run("model.faces", json!({"body": piece}))?;
    let d = faces["faces"].as_array().cloned().unwrap_or_default().iter()
        .filter_map(|f| point(&f["centroid"]).or_else(|| point(&f["point"])))
        .map(|c| dot([c[0] - o[0], c[1] - o[1], c[2] - o[2]], n))
        .max_by(|a, b| a.abs().total_cmp(&b.abs())).unwrap_or(0.0);
    Ok(d > 0.0)
}

fn infill(p: &Value) -> Result<Value, PluginError> {
    let body = p["body"][0]["name"].as_str().or_else(|| p["body"].as_str())
        .ok_or_else(|| invalid("body", "pick the body to fill"))?.to_string();
    let base = Zone { pattern: pattern_of(p, "pattern", "grid")?, target: pct(p, "density", 20.0)?, input: 0.0,
                      angle: num(p, "angle", 0.0), space: num(p, "spacing", 0.0).max(0.0) };
    let (lw, lh) = (num(p, "line_width", 0.45), num(p, "layer_height", 0.2));
    let wall_loops = num(p, "wall_loops", 3.0).round().max(0.0);
    let top = num(p, "top_layers", 4.0).round().max(0.0);
    let bottom = num(p, "bottom_layers", 4.0).round().max(0.0);
    let lines = num(p, "infill_lines", 2.0).round().max(1.0);
    let calibrate = p["calibrate"].as_bool().unwrap_or(true);
    if lw <= 0.0 || lh <= 0.0 {
        return Err(invalid("line_width", "line width and layer height must be positive"));
    }
    let mut notices: Vec<String> = vec![];
    let cuts = cuts(p, &base, &mut notices)?;

    let before = measure()?;
    let start = before.iter().find(|b| b.name == body).ok_or_else(|| invalid("body", format!("no body `{body}`")))?.clone();

    // a free parameter prefix: inf1_, inf2_, ...
    let params = run("parameters.list", json!({}))?;
    let taken: Vec<String> = params["parameters"].as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str().map(String::from)).collect()).unwrap_or_default();
    let n = (1..1000).find(|n| !taken.iter().any(|t| t.starts_with(&format!("inf{n}_")))).unwrap_or(999);
    let mut op = Op { pre: format!("inf{n}_"), features: vec![], stop: p["stop_before"].as_str().unwrap_or("").to_string(),
                      est: vec![0.0; 10], w_est: lines * lw, sketches: vec![],
                      lang: p["lang"].as_str().unwrap_or(LANG).to_string() };

    op.param("line_width", &format!("{lw} mm"), false)?;
    op.param("layer_height", &format!("{lh} mm"), false)?;
    op.param("wall_loops", &format!("{wall_loops}"), true)?;
    op.param("top_layers", &format!("{top}"), true)?;
    op.param("bottom_layers", &format!("{bottom}"), true)?;
    op.param("infill_lines", &format!("{lines}"), true)?;
    op.param("alpha", "45 deg", false)?;
    op.param("w", &format!("{0}infill_lines*{0}line_width", op.pre), false)?;

    // ---- the region: the whole body, or the geometry of features
    let core = op.p("Core");
    let feats: Vec<String> = p["features"].as_str().unwrap_or("").split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    op.core(&body, &core, wall_loops > 0.0, top > 0.0, bottom > 0.0)?;
    if !feats.is_empty() {
        let names0: Vec<String> = measure()?.into_iter().map(|b| b.name).collect();
        run("timeline.copy", json!({"features": feats}))?;
        let pasted = run("timeline.paste", json!({}))?;
        for f in pasted["pasted"].as_array().cloned().unwrap_or_default() {
            let name = f["name"].as_str().unwrap_or("").to_string();
            let def = run("timeline.inspect", json!({"feature": name}))?;
            let mut set = json!({"operation": "new_body"});
            if def["definition"].get("targets").is_some() {
                set["targets"] = json!([]);
            }
            run("timeline.edit", json!({"feature": name, "set": set}))?;
            op.features.push(name);
        }
        let fresh: Vec<String> = measure()?.into_iter().map(|b| b.name).filter(|b| !names0.contains(b)).collect();
        if fresh.is_empty() {
            return Err(invalid("features", "these features add no geometry of their own"));
        }
        let region = op.p("Region");
        for (k, f) in fresh.iter().enumerate() {
            run("body.rename", json!({"body": f, "name": if k == 0 { region.clone() } else { format!("{region}{k}") }}))?;
        }
        let rest: Vec<String> = (1..fresh.len()).map(|k| format!("{region}{k}")).collect();
        if !rest.is_empty() {
            op.feat("solid.combine", json!({"target": region, "tools": rest, "operation": "join", "name": op.p("RegionJoin")}))?;
        }
        op.feat("solid.combine", json!({"target": core, "tools": [region], "operation": "intersect", "name": op.p("Region")}))?;
    }

    // ---- zones: split the core at every zone's plane
    let mut pieces = vec![core.clone()];
    for c in &cuts {
        let now = measure()?;
        let mut next = vec![];
        let mut hit = false;
        for pc in &pieces {
            let b = now.iter().find(|b| &b.name == pc).cloned();
            if b.map(|b| { let (lo, hi) = span(c.o, c.n, &b); lo < -1e-3 && hi > 1e-3 }).unwrap_or(false) {
                let names0: Vec<String> = measure()?.into_iter().map(|b| b.name).collect();
                op.feat("solid.split_body", json!({"body": pc, "plane": {"origin": c.o, "normal": c.n},
                                                   "name": op.p(&format!("Split{}_{}", c.k, next.len()))}))?;
                let fresh: Vec<String> = measure()?.into_iter().map(|b| b.name).filter(|n| !names0.contains(n)).collect();
                hit |= !fresh.is_empty();
                next.push(pc.clone());
                next.extend(fresh);
            } else {
                next.push(pc.clone());
            }
        }
        if !hit {
            notices.push(format!("zone {}: its plane does not cross the infill; the zone takes a whole side or nothing", c.k));
        }
        pieces = next;
        if pieces.len() > 24 {
            return Err(invalid("zone_count", format!("{} pieces: the zone planes cut the part too finely", pieces.len())));
        }
    }
    // ---- each piece belongs to the last zone whose side it lies on, else to zone 1
    let now = measure()?;
    let mut units: Vec<(String, usize, Body)> = vec![]; // (piece, zone number, box)
    for (u, pc) in pieces.iter().enumerate() {
        let b = now.iter().find(|b| &b.name == pc).cloned().ok_or_else(|| invalid("zone_count", format!("piece {pc} is missing")))?;
        let mut k = 1;
        for c in &cuts {
            if plus_side(pc, &b, c.o, c.n)? == c.plus {
                k = c.k;
            }
        }
        let name = op.p(&format!("Zone{}", u + 1));
        run("body.rename", json!({"body": pc, "name": name}))?;
        units.push((name, k, Body { name: String::new(), ..b }));
    }
    let mut zones: Vec<(usize, Zone)> = vec![(1, base.clone())];
    zones.extend(cuts.iter().map(|c| (c.k, c.zone.clone())));
    zones.retain(|(k, _)| {
        let used = units.iter().any(|u| u.1 == *k);
        if !used {
            notices.push(format!("zone {k} holds no part of the infill"));
        }
        used
    });
    for (k, z) in zones.iter_mut() {
        z.input = z.target.min(max_density(&z.pattern));
        op.param(&format!("density{k}"), &format!("{:.5}", z.input), true)?;
        if z.space > 0.0 {
            op.param(&format!("space{k}"), &format!("{} mm", z.space), false)?;
            op.est[*k] = z.space;
        } else if z.pattern == "honeycomb3d" {
            let a = octa_spacing(op.w_est, z.input);
            op.param(&format!("space{k}"), &format!("{a:.4} mm"), false)?;
            op.est[*k] = a;
        } else {
            let f = spacing(&z.pattern).replace('W', &op.p("w")).replace("PHI", &op.p(&format!("density{k}")));
            op.param(&format!("space{k}"), &f, false)?;
            op.est[*k] = spacing_mm(&z.pattern, op.w_est, z.input);
        }
    }
    let zone_of = |k: usize| zones.iter().find(|z| z.0 == k).map(|z| z.1.clone()).unwrap();
    // zones the calibration leaves alone first: a parameter change rebuilds what comes after it
    units.sort_by_key(|u| zone_of(u.1).tunable());

    // ---- per piece, locally: the infill body F = (lattice + a 0.05 mm skin inside the piece) within the piece.
    // The skin ties every wall end to one body, so F is a single body whatever an edit does to the pattern;
    // only the piece's own small bodies take part, never the whole part.
    let mut fills = vec![];
    for (i, (piece, k, b)) in units.iter().enumerate() {
        let u = i + 1;
        let z = zone_of(*k);
        let g = op.lattice(u, *k, &z, b, piece)?;
        let (sk, zc) = (op.p(&format!("Skin{u}")), op.p(&format!("Within{u}")));
        op.copy(piece, &sk, "0 mm", &format!("SkinCopy{u}"))?;
        op.feat("solid.shell", json!({"faces": [], "body": sk, "thickness": "0.05 mm", "direction": "inside", "name": op.p(&format!("ZoneSkin{u}"))}))?;
        op.feat("solid.combine", json!({"target": g, "tools": [sk], "operation": "join", "name": op.p(&format!("Tie{u}"))}))?;
        op.copy(piece, &zc, "0 mm", &format!("ZoneCopy{u}"))?;
        op.feat("solid.combine", json!({"target": g, "tools": [zc], "operation": "intersect", "name": op.p(&format!("Infill{u}"))}))?;
        fills.push(g);
    }
    // real fill per zone number, over all its pieces
    let keys: Vec<usize> = zones.iter().map(|z| z.0).collect();
    let fill_of = |m: &[Body]| -> Vec<f64> {
        keys.iter().map(|k| {
            let (mut f, mut c) = (0.0, 0.0);
            for (j, unit) in units.iter().enumerate() {
                if unit.1 == *k {
                    f += m.iter().find(|b| b.name == fills[j]).map(|b| b.volume).unwrap_or(0.0);
                    c += unit.2.volume;
                }
            }
            if c > 0.0 { f / c } else { 0.0 }
        }).collect()
    };
    let mut real = fill_of(&measure()?);
    // ---- match each zone's real fill to its target (cheap: the part itself is not touched yet)
    if calibrate {
        for _ in 0..2 {
            // every zone that is off by more than half a point, in one change: one rebuild per round
            let mut changes = serde_json::Map::new();
            for (i, (k, z)) in zones.iter_mut().enumerate() {
                if z.tunable() && real[i] > 0.0 && (real[i] - z.target).abs() > 0.005 {
                    z.input = (z.input * z.target / real[i]).clamp(0.02, max_density(&z.pattern));
                    changes.insert(op.p(&format!("density{k}")), json!(format!("{:.5}", z.input)));
                }
            }
            if changes.is_empty() {
                break;
            }
            run("parameters.change", json!({"changes": changes}))?;
            real = fill_of(&measure()?);
        }
    }
    // ---- one cut and one join on the part
    let pieces_n: Vec<String> = units.iter().map(|u| u.0.clone()).collect();
    op.feat("solid.combine", json!({"target": body, "tools": pieces_n, "operation": "cut", "name": op.p("Hollow")}))?;
    op.feat("solid.combine", json!({"target": body, "tools": fills, "operation": "join", "name": op.p("Fill")}))?;

    let tag = if feats.is_empty() { body.clone() } else { feats.join(", ") };
    run("timeline.group", json!({"name": format!("Infill: {tag}"), "features": op.features}))?;
    if !op.sketches.is_empty() {
        let tagn = op.pre.trim_start_matches("inf").trim_end_matches('_');
        run("browser.group", json!({"folder": "sketches", "name": format!("Infill {tagn}"), "items": op.sketches}))?;
    }

    let after = measure()?;
    let end = after.iter().find(|b| b.name == body).cloned();
    let extra: Vec<String> = after.iter().map(|b| b.name.clone()).filter(|n| !before.iter().any(|b| &b.name == n)).collect();
    Ok(json!({
        "body": body,
        "parameters": op.pre,
        "zones": zones.iter().zip(&real).map(|((k, z), r)| json!({
            "zone": k, "pattern": z.pattern, "density_target": z.target, "density_real": (r * 1e4).round() / 1e4,
            "spacing_mm": (op.est[*k] * 100.0).round() / 100.0,
            "pieces": units.iter().filter(|u| u.1 == *k).count(),
            "core_mm3": (units.iter().filter(|u| u.1 == *k).map(|u| u.2.volume).sum::<f64>() * 10.0).round() / 10.0})).collect::<Vec<_>>(),
        "volume_before_mm3": (start.volume * 10.0).round() / 10.0,
        "volume_after_mm3": end.as_ref().map(|b| (b.volume * 10.0).round() / 10.0),
        "closed": end.map(|b| b.closed),
        "extra_bodies": extra,
        "notices": notices,
    }))
}


impl Guest for Plugin {
    fn execute(entry: String, params: String) -> Result<String, PluginError> {
        let p: Value = serde_json::from_str(&params).map_err(|e| invalid("params", e))?;
        match entry.as_str() {
            "infill" => match infill(&p) {
                Err(PluginError::InvalidInput(f)) if f.field == STOP => Ok(json!({"stopped_before": f.reason}).to_string()),
                r => r.map(|v| v.to_string()),
            },
            _ => Err(invalid("entry", format!("no entry `{entry}`"))),
        }
    }
}

export!(Plugin);
