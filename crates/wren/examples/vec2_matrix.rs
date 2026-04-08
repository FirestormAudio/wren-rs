// Example: Foreign Math Library — Vec2 and Mat2
//
// Demonstrates:
//   - Foreign classes with custom (multi-arg) constructors via #[wren_allocate]
//   - Methods that accept foreign class instances as parameters (FromSlot blanket)
//   - Methods that return new foreign class instances (ToSlot blanket)
//   - Static factory methods on foreign classes
//
// The blanket ToSlot/FromSlot impls for T: WrenForeign + Clone make all of
// this work automatically — the macro system calls wrenGetVariable internally
// to load the class into a scratch slot before set_slot_new_foreign.

use wren::foreign::{ForeignClassRegistry, ForeignMethodRegistry, WrenForeign, WrenSlotApi};
use wren::WrenVm;
use wren_macros::{wren, wren_methods, WrenForeign};

// ── Vec2 ──────────────────────────────────────────────────────────────

/// 2D vector backed by f64 components.
///
/// Uses `#[wren_allocate]` so the default no-arg allocator is suppressed.
/// The custom `WrenForeign` impl reads `x` and `y` from constructor slots.
#[derive(Clone, WrenForeign)]
#[wren_allocate]
struct Vec2 {
    x: f64,
    y: f64,
}

impl WrenForeign for Vec2 {
    fn class_name() -> &'static str {
        "Vec2"
    }

    fn constructor_signature() -> &'static str {
        "new(x, y)"
    }

    fn allocate(vm: &dyn WrenSlotApi) -> wren_core::error::WrenResult<Self> {
        use wren_core::foreign::FromSlot;
        Ok(Vec2 {
            x: f64::from_slot(vm, 1)?,
            y: f64::from_slot(vm, 2)?,
        })
    }
}

#[wren_methods]
impl Vec2 {
    #[wren(getter)]
    fn x(&self) -> f64 {
        self.x
    }

    #[wren(getter)]
    fn y(&self) -> f64 {
        self.y
    }

    #[wren(getter)]
    fn magnitude(&self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }

    /// Returns a new normalized Vec2 — demonstrates ToSlot for WrenForeign.
    #[wren(getter)]
    fn normalize(&self) -> Vec2 {
        let m = (self.x * self.x + self.y * self.y).sqrt();
        if m == 0.0 {
            Vec2 { x: 0.0, y: 0.0 }
        } else {
            Vec2 {
                x: self.x / m,
                y: self.y / m,
            }
        }
    }

    /// Add two Vec2s — demonstrates both FromSlot and ToSlot for WrenForeign.
    #[wren]
    fn add(&self, other: Vec2) -> Vec2 {
        Vec2 {
            x: self.x + other.x,
            y: self.y + other.y,
        }
    }

    #[wren]
    fn sub(&self, other: Vec2) -> Vec2 {
        Vec2 {
            x: self.x - other.x,
            y: self.y - other.y,
        }
    }

    #[wren]
    fn scale(&self, s: f64) -> Vec2 {
        Vec2 {
            x: self.x * s,
            y: self.y * s,
        }
    }

    #[wren]
    fn dot(&self, other: Vec2) -> f64 {
        self.x * other.x + self.y * other.y
    }

    /// 2D cross product — the z-component of the 3D cross product.
    #[wren]
    fn cross(&self, other: Vec2) -> f64 {
        self.x * other.y - self.y * other.x
    }

    #[allow(non_snake_case)]
    #[wren(getter)]
    fn toString(&self) -> String {
        format!("({:.4}, {:.4})", self.x, self.y)
    }
}

// ── Mat2 ──────────────────────────────────────────────────────────────

/// 2×2 matrix in row-major order: [m00, m01, m10, m11].
#[derive(Clone, Default, WrenForeign)]
struct Mat2 {
    m00: f64,
    m01: f64,
    m10: f64,
    m11: f64,
}

#[wren_methods]
impl Mat2 {
    /// Identity matrix — static factory.
    #[wren(getter, static)]
    fn identity() -> Mat2 {
        Mat2 {
            m00: 1.0,
            m01: 0.0,
            m10: 0.0,
            m11: 1.0,
        }
    }

    /// Rotation matrix for angle θ (radians) — static factory.
    #[wren(static)]
    fn rotation(theta: f64) -> Mat2 {
        let (s, c) = (theta.sin(), theta.cos());
        Mat2 {
            m00: c,
            m01: -s,
            m10: s,
            m11: c,
        }
    }

    /// Non-uniform scale matrix — static factory.
    #[wren(static)]
    fn scale(sx: f64, sy: f64) -> Mat2 {
        Mat2 {
            m00: sx,
            m01: 0.0,
            m10: 0.0,
            m11: sy,
        }
    }

    /// Multiply matrix by a Vec2.
    #[wren(name = "mulVec")]
    fn mul_vec(&self, v: Vec2) -> Vec2 {
        Vec2 {
            x: self.m00 * v.x + self.m01 * v.y,
            y: self.m10 * v.x + self.m11 * v.y,
        }
    }

    #[allow(non_snake_case)]
    #[wren(getter)]
    fn toString(&self) -> String {
        format!(
            "[{:.4} {:.4} / {:.4} {:.4}]",
            self.m00, self.m01, self.m10, self.m11
        )
    }
}

// ── Runner ────────────────────────────────────────────────────────────

fn main() {
    println!("=== Foreign Math Library (Vec2 + Mat2) ===\n");

    let mut class_registry = ForeignClassRegistry::new();
    let mut method_registry = ForeignMethodRegistry::new();

    Vec2::register(&mut class_registry, &mut method_registry);
    Mat2::register(&mut class_registry, &mut method_registry);

    let mut vm = WrenVm::with_foreign(
        |text| print!("{text}"),
        None,
        None,
        method_registry,
        class_registry,
    );

    // Combine the generated Wren declarations with the example script.
    let vec2_wren = Vec2::to_wren();
    let mat2_wren = Mat2::to_wren();
    let script_body = include_str!("../../../examples/vec2_matrix.wren");

    // The script uses `mulVec` in Wren but we registered `mul_vec` with the
    // Rust snake_case name, which the macro maps to `mulVec` (camelCase) in
    // method signatures. Verify with to_wren() output:
    let script = format!("{vec2_wren}\n{mat2_wren}\n\n{script_body}");

    match vm.interpret("main", &script) {
        Ok(()) => {}
        Err(e) => eprintln!("Error: {e:?}"),
    }
}
