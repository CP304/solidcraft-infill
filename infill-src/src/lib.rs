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

const PATTERNS: [&str; 7] = ["honeycomb", "grid", "triangles", "stars", "aligned", "cubic", "lateral"];

/// Wall spacing (cell key width for honeycomb) from wall width W and density PHI (area fraction, exact).
fn spacing(p: &str) -> &'static str {
    match p {
        "honeycomb" => "W*sqrt(1-PHI)/(1-sqrt(1-PHI))",
        "grid" | "lateral" => "W/(1-sqrt(1-PHI))",
        "triangles" => "1.5*W/(1-sqrt(1-PHI))",
        "stars" | "cubic" => "6*W/(3-sqrt(9-12*PHI))",
        _ => "W/PHI", // aligned
    }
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
    if p == "stars" || p == "cubic" { 0.74 } else { 0.9 }
}

#[derive(Clone, Debug)]
struct Zone {
    pattern: String,
    target: f64, // fraction
    input: f64,  // fraction fed to the spacing formula
    angle: f64,
}

// ---------------------------------------------------------------- the operation

struct Op {
    lat_tan: f64, // tan of the lateral tilt at build time
    pre: String,
    features: Vec<String>,
    stop: String, // debugging: stop before the feature of this name and keep what is built
}

const STOP: &str = "__stop__";

impl Op {
    fn p(&self, n: &str) -> String {
        format!("{}{}", self.pre, n)
    }

    fn feat(&mut self, cmd: &str, args: Value) -> Result<Value, PluginError> {
        let n = args["name"].as_str().unwrap_or("").to_string();
        if !self.stop.is_empty() && n == self.stop {
            return Err(invalid(STOP, n));
        }
        if !n.is_empty() {
            self.features.push(n.clone());
        }
        run(cmd, args).map_err(|e| match e {
            PluginError::InvalidInput(f) => PluginError::InvalidInput(f),
            other => invalid("infill", format!("feature `{n}` ({cmd}) failed: {other:?}")),
        })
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

    /// The pattern of zone `i` as ONE body reaching past the zone on every side (`Lattice<i>`).
    fn lattice(&mut self, i: usize, z: &Zone, b: &Body) -> Result<String, PluginError> {
        let (x0, y0, z0) = (b.min[0], b.min[1], b.min[2]);
        let (x1, y1, z1) = (b.max[0], b.max[1], b.max[2]);
        let (cx, cy, zm) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, (z0 + z1) / 2.0);
        let r = ((x1 - x0).hypot(y1 - y0)) / 2.0 + 2.0;
        let h = (z1 - z0) + 2.0;
        let a = self.p(&format!("space{i}"));
        let w = self.p("w");
        let g = self.p(&format!("Lattice{i}"));
        if z.pattern == "honeycomb" {
            // block and field = the zone's box, 1 mm larger: cells only where the zone is; the uncut top
            // 0.5 mm (depth stops short) keeps the web one body
            let (bx, by) = (x1 - x0 + 2.0, y1 - y0 + 2.0);
            self.feat("solid.box", json!({"length": r4(bx), "width": r4(by), "height": r4(h),
                "center": [r4(cx), r4(cy), r4(zm)], "operation": "new", "body_name": g, "name": self.p(&format!("Block{i}"))}))?;
            let sk = self.p(&format!("Field{i}"));
            self.feat("sketch.create", json!({"plane": "XY", "offset": r4(z0 - 1.0), "name": sk}))?;
            run("sketch.rectangle.center", json!({"center": [r4(cx), r4(cy)], "corner": [r4(cx + bx / 2.0), r4(cy + by / 2.0)]}))?;
            run("sketch.finish", json!({}))?;
            self.feat("solid.cell_grid", json!({"sketch": sk, "shape": "hexagon", "size": a, "web": w, "depth": r4(z1 + 0.5 - (z0 - 1.0)),
                "clip": "free", "angle": format!("{} deg", z.angle), "anchor": [r4(cx), r4(cy), r4(z0 - 1.0)],
                "targets": [g], "name": self.p(&format!("Cells{i}"))}))?;
            return Ok(g);
        }
        let (zb, zt) = (r4(z0 - 1.0 - zm), r4(z1 + 1.0 - zm)); // sketch y = world z - zm
        for (j, (th, off, tilt)) in families(&z.pattern).into_iter().enumerate() {
            let t = (th + z.angle).to_radians();
            let xd = [r12(-t.sin()), r12(t.cos()), 0.0];
            // tilted walls lean tan*h/2 either way over the zone's height: the wall count must cover that,
            // the extrusion (across the walls' plane) need not
            let lean = match tilt { 1 | -1 => 0.7072, 2 | -2 => self.lat_tan, _ => 0.0 } * h / 2.0;
            let rk = if tilt != 0 { format!("({:.4} mm + {:.4} mm)", r, lean + 1.0) } else { format!("{:.4} mm", r) };
            let tan = match tilt {
                1 => "1/sqrt(2)".to_string(),
                -1 => "-1/sqrt(2)".to_string(),
                2 => format!("tan({}alpha)", self.pre),
                -2 => format!("-tan({}alpha)", self.pre),
                _ => "0".to_string(),
            };
            let x = |zz: f64, s: &str| format!("-ceil({rk}/{a})*{a} + {off}*{a} + ({tan})*({zz} mm) {s} {w}/2");
            let sk = self.p(&format!("Family{i}_{j}"));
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
                                "name": self.p(&format!("Walls{i}_{j}"))});
            if j == 0 {
                ex["operation"] = json!("new");
                ex["body_name"] = json!(g);
            } else {
                ex["operation"] = json!("join");
                ex["targets"] = json!([g]);
            }
            self.feat("solid.extrude", ex)?;
        }
        self.clip(i, g, b)
    }

    /// Cut the lattice down to the zone's box (1 mm larger, full lattice height, so the bar that keeps it
    /// one body stays): booleans with the far smaller body are faster and much more robust.
    fn clip(&mut self, i: usize, g: String, b: &Body) -> Result<String, PluginError> {
        let c = self.p(&format!("Clip{i}"));
        self.feat("solid.box", json!({"length": r4(b.max[0] - b.min[0] + 2.0), "width": r4(b.max[1] - b.min[1] + 2.0),
            "height": r4(b.max[2] - b.min[2] + 2.0), "center": [r4((b.min[0] + b.max[0]) / 2.0), r4((b.min[1] + b.max[1]) / 2.0),
            r4((b.min[2] + b.max[2]) / 2.0)], "operation": "new", "body_name": c, "name": self.p(&format!("ClipBox{i}"))}))?;
        self.feat("solid.combine", json!({"target": g, "tools": [c], "operation": "intersect", "name": self.p(&format!("ClipLattice{i}"))}))?;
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

/// Distance from a point to a box (0 inside).
fn dist_box(pt: [f64; 3], b: &Body) -> f64 {
    let mut s = 0.0;
    for k in 0..3 {
        let d = (b.min[k] - pt[k]).max(0.0).max(pt[k] - b.max[k]);
        s += d * d;
    }
    s.sqrt()
}

fn point(v: &Value) -> Option<[f64; 3]> {
    Some([v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?])
}

/// Split planes (origin, normal) from picked flat faces and from "x=10; z=5".
fn split_planes(p: &Value) -> Result<Vec<([f64; 3], [f64; 3])>, PluginError> {
    let mut out = vec![];
    if let Some(faces) = p["split_faces"].as_array() {
        for f in faces {
            let body = f["body"].as_str().ok_or_else(|| invalid("split_faces", "a face without its body"))?;
            let idx = f["index"].as_u64().ok_or_else(|| invalid("split_faces", "a face without its index"))?;
            let pt = point(&f["point"]).ok_or_else(|| invalid("split_faces", "a face without a point"))?;
            let list = run("model.faces", json!({"body": body}))?;
            let face = list["faces"].as_array().and_then(|a| a.iter().find(|x| x["index"].as_u64() == Some(idx)))
                .ok_or_else(|| invalid("split_faces", format!("no face {idx} on {body}")))?;
            let n = point(&face["plane_normal"]).ok_or_else(|| invalid("split_faces", format!("face {idx} of {body} is not flat")))?;
            out.push((pt, n));
        }
    }
    for part in p["split_planes"].as_str().unwrap_or("").split([';', ',']) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (ax, v) = part.split_once('=').ok_or_else(|| invalid("split_planes", format!("`{part}`: write x=10, y=0 or z=5")))?;
        let v: f64 = v.trim().trim_end_matches("mm").trim().parse().map_err(|_| invalid("split_planes", format!("`{part}`: not a number")))?;
        let k = match ax.trim() { "x" | "X" => 0, "y" | "Y" => 1, "z" | "Z" => 2, _ => return Err(invalid("split_planes", format!("`{part}`: axis x, y or z"))) };
        let (mut o, mut n) = ([0.0; 3], [0.0; 3]);
        o[k] = v;
        n[k] = 1.0;
        out.push((o, n));
    }
    Ok(out)
}

/// Does the plane pass through the box (corners on both sides)?
fn crosses(o: [f64; 3], n: [f64; 3], b: &Body) -> bool {
    let (mut lo, mut hi) = (f64::MAX, f64::MIN);
    for c in 0..8 {
        let q = [if c & 1 == 0 { b.min[0] } else { b.max[0] }, if c & 2 == 0 { b.min[1] } else { b.max[1] },
                 if c & 4 == 0 { b.min[2] } else { b.max[2] }];
        let d = (q[0] - o[0]) * n[0] + (q[1] - o[1]) * n[1] + (q[2] - o[2]) * n[2];
        lo = lo.min(d);
        hi = hi.max(d);
    }
    lo < -1e-3 && hi > 1e-3
}

fn infill(p: &Value) -> Result<Value, PluginError> {
    let body = p["body"][0]["name"].as_str().or_else(|| p["body"].as_str())
        .ok_or_else(|| invalid("body", "pick the body to fill"))?.to_string();
    let base = Zone { pattern: pattern_of(p, "pattern", "grid")?, target: pct(p, "density", 20.0)?, input: 0.0, angle: num(p, "angle", 0.0) };
    let second = Zone { pattern: pattern_of(p, "zone_pattern", "honeycomb")?, target: pct(p, "zone_density", 60.0)?, input: 0.0, angle: num(p, "angle", 0.0) };
    let (lw, lh) = (num(p, "line_width", 0.45), num(p, "layer_height", 0.2));
    let wall_loops = num(p, "wall_loops", 3.0).round().max(0.0);
    let top = num(p, "top_layers", 4.0).round().max(0.0);
    let bottom = num(p, "bottom_layers", 4.0).round().max(0.0);
    let lines = num(p, "infill_lines", 2.0).round().max(1.0);
    let calibrate = p["calibrate"].as_bool().unwrap_or(true);
    if lw <= 0.0 || lh <= 0.0 {
        return Err(invalid("line_width", "line width and layer height must be positive"));
    }

    let before = measure()?;
    let start = before.iter().find(|b| b.name == body).ok_or_else(|| invalid("body", format!("no body `{body}`")))?.clone();

    // a free parameter prefix: inf1_, inf2_, ...
    let params = run("parameters.list", json!({}))?;
    let taken: Vec<String> = params["parameters"].as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str().map(String::from)).collect()).unwrap_or_default();
    let n = (1..1000).find(|n| !taken.iter().any(|t| t.starts_with(&format!("inf{n}_")))).unwrap_or(999);
    let mut op = Op { lat_tan: num(p, "lateral_angle", 45.0).to_radians().tan().abs(), pre: format!("inf{n}_"), features: vec![], stop: p["stop_before"].as_str().unwrap_or("").to_string() };

    op.param("line_width", &format!("{lw} mm"), false)?;
    op.param("layer_height", &format!("{lh} mm"), false)?;
    op.param("wall_loops", &format!("{wall_loops}"), true)?;
    op.param("top_layers", &format!("{top}"), true)?;
    op.param("bottom_layers", &format!("{bottom}"), true)?;
    op.param("infill_lines", &format!("{lines}"), true)?;
    op.param("alpha", &format!("{} deg", num(p, "lateral_angle", 45.0)), false)?;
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

    // ---- zones: split the core at faces and planes
    let mut pieces = vec![core.clone()];
    let mut notices: Vec<String> = vec![];
    for (k, (o, nrm)) in split_planes(p)?.into_iter().enumerate() {
        let n0 = pieces.len();
        let now = measure()?;
        let mut next = vec![];
        for pc in &pieces {
            let b = now.iter().find(|b| &b.name == pc).cloned();
            if b.map(|b| crosses(o, nrm, &b)).unwrap_or(false) {
                let names0: Vec<String> = measure()?.into_iter().map(|b| b.name).collect();
                op.feat("solid.split_body", json!({"body": pc, "plane": {"origin": o, "normal": nrm},
                                                   "name": op.p(&format!("Split{k}_{}", next.len()))}))?;
                next.push(pc.clone());
                next.extend(measure()?.into_iter().map(|b| b.name).filter(|n| !names0.contains(n)));
            } else {
                next.push(pc.clone());
            }
        }
        if next.len() == n0 {
            notices.push(format!("split {} at {:?} normal {:?} misses the infill core: ignored", k + 1, o, nrm));
        }
        pieces = next;
    }
    let mut zones_n = vec![];
    for (i, pc) in pieces.iter().enumerate() {
        let z = op.p(&format!("Zone{}", i + 1));
        run("body.rename", json!({"body": pc, "name": z}))?;
        zones_n.push(z);
    }
    let now = measure()?;
    let zb: Vec<Body> = zones_n.iter().map(|z| now.iter().find(|b| &b.name == z).cloned()
        .ok_or_else(|| invalid("split", format!("zone {z} is missing")))).collect::<Result<_, _>>()?;
    if zb.len() > 12 {
        return Err(invalid("split_planes", format!("{} zones: at most 12 in one run", zb.len())));
    }

    // ---- settings per zone: nearest zone to each picked face or region point
    let mut zones: Vec<Zone> = vec![base.clone(); zb.len()];
    let nearest = |pt: [f64; 3]| (0..zb.len()).min_by(|&a, &b| dist_box(pt, &zb[a]).total_cmp(&dist_box(pt, &zb[b]))).unwrap();
    for f in p["zone_faces"].as_array().cloned().unwrap_or_default() {
        if let Some(pt) = point(&f["point"]) {
            zones[nearest(pt)] = second.clone();
        }
    }
    let rj = p["regions"].as_str().unwrap_or("").trim();
    if !rj.is_empty() {
        let regs: Value = serde_json::from_str(rj).map_err(|e| invalid("regions", e))?;
        for r in regs.as_array().cloned().unwrap_or_default() {
            let pt = point(&r["point"]).ok_or_else(|| invalid("regions", "each zone needs a point [x,y,z]"))?;
            zones[nearest(pt)] = Zone { pattern: pattern_of(&r, "pattern", &base.pattern)?, target: pct(&r, "density", base.target * 100.0)?,
                                        input: 0.0, angle: num(&r, "angle", base.angle) };
        }
    }
    for (i, z) in zones.iter_mut().enumerate() {
        z.input = z.target.min(max_density(&z.pattern));
        op.param(&format!("density{}", i + 1), &format!("{:.5}", z.input), true)?;
        let f = spacing(&z.pattern).replace('W', &op.p("w")).replace("PHI", &op.p(&format!("density{}", i + 1)));
        op.param(&format!("space{}", i + 1), &f, false)?;
    }

    // ---- per zone, locally: the infill body F = (lattice + a 0.05 mm skin inside the zone) within the zone.
    // The skin ties every wall end to one body, so F is a single body whatever an edit does to the pattern;
    // only the zone's own small bodies take part, never the whole part.
    let mut fills = vec![];
    for i in 0..zb.len() {
        let z = zones[i].clone();
        let g = op.lattice(i + 1, &z, &zb[i])?;
        let (sk, zc) = (op.p(&format!("Skin{}", i + 1)), op.p(&format!("Within{}", i + 1)));
        op.copy(&zones_n[i], &sk, "0 mm", &format!("SkinCopy{}", i + 1))?;
        op.feat("solid.shell", json!({"faces": [], "body": sk, "thickness": "0.05 mm", "direction": "inside", "name": op.p(&format!("ZoneSkin{}", i + 1))}))?;
        op.feat("solid.combine", json!({"target": g, "tools": [sk], "operation": "join", "name": op.p(&format!("Tie{}", i + 1))}))?;
        op.copy(&zones_n[i], &zc, "0 mm", &format!("ZoneCopy{}", i + 1))?;
        op.feat("solid.combine", json!({"target": g, "tools": [zc], "operation": "intersect", "name": op.p(&format!("Infill{}", i + 1))}))?;
        fills.push(g);
    }
    let fill_of = |m: &[Body]| -> Vec<f64> {
        fills.iter().zip(&zb).map(|(f, z)| m.iter().find(|b| &b.name == f).map(|b| b.volume).unwrap_or(0.0) / z.volume).collect()
    };
    let mut real = fill_of(&measure()?);
    // ---- match each zone's real fill to its target (cheap: the part itself is not touched yet)
    if calibrate {
        for _ in 0..2 {
            // every zone that is off by more than half a point, in one change: one rebuild per round
            let mut changes = serde_json::Map::new();
            for (i, z) in zones.iter_mut().enumerate() {
                if real[i] > 0.0 && (real[i] - z.target).abs() > 0.005 {
                    z.input = (z.input * z.target / real[i]).clamp(0.02, max_density(&z.pattern));
                    changes.insert(op.p(&format!("density{}", i + 1)), json!(format!("{:.5}", z.input)));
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
    op.feat("solid.combine", json!({"target": body, "tools": zones_n, "operation": "cut", "name": op.p("Hollow")}))?;
    op.feat("solid.combine", json!({"target": body, "tools": fills, "operation": "join", "name": op.p("Fill")}))?;

    let tag = if feats.is_empty() { body.clone() } else { feats.join(", ") };
    run("timeline.group", json!({"name": format!("Infill: {tag}"), "features": op.features}))?;

    let after = measure()?;
    let end = after.iter().find(|b| b.name == body).cloned();
    let extra: Vec<String> = after.iter().map(|b| b.name.clone()).filter(|n| !before.iter().any(|b| &b.name == n)).collect();
    Ok(json!({
        "body": body,
        "parameters": op.pre,
        "zones": zones.iter().zip(&zones_n).zip(&real).zip(&zb).map(|(((z, n), r), b)| json!({
            "zone": n, "pattern": z.pattern, "density_target": z.target, "density_real": (r * 1e4).round() / 1e4,
            "core_mm3": (b.volume * 10.0).round() / 10.0})).collect::<Vec<_>>(),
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
