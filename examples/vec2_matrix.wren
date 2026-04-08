// Foreign math library: Vec2 and Mat2
//
// Vec2 and Mat2 are foreign classes provided by the Rust runner (vec2_matrix.rs).
// This script demonstrates their use in a 2D particle simulation.
//
// Run via: cargo run --example vec2_matrix

// --- Vec2 demo ---
System.print("=== Vec2 Operations ===")

var a = Vec2.new(3, 4)
var b = Vec2.new(1, 2)

System.print("a = %(a)")
System.print("b = %(b)")
System.print("a + b = %(a.add(b))")
System.print("a - b = %(a.sub(b))")
System.print("a * 2.0 = %(a.scale(2))")
System.print("|a| (magnitude) = %(a.magnitude)")
System.print("a normalized = %(a.normalize)")
System.print("a dot b = %(a.dot(b))")
System.print("a cross b = %(a.cross(b))")

// --- Mat2 demo ---
System.print("\n=== Mat2 Operations ===")

var identity = Mat2.identity
System.print("Identity: %(identity)")

var rot90 = Mat2.rotation(Num.pi / 2)
System.print("Rot90 * (1,0) = %(rot90.mulVec(Vec2.new(1, 0)))")
System.print("Rot90 * (0,1) = %(rot90.mulVec(Vec2.new(0, 1)))")

var scaleM = Mat2.scale(2, 3)
System.print("Scale(2,3) * (1,1) = %(scaleM.mulVec(Vec2.new(1, 1)))")

// --- Particle simulation ---
System.print("\n=== 2D Particle Simulation ===")
System.print("Simulating 8 particles under a central gravitational field\n")

class Particle {
  construct new(pos, vel, mass) {
    _pos  = pos
    _vel  = vel
    _mass = mass
  }

  pos  { _pos }
  vel  { _vel }
  mass { _mass }

  update(force, dt) {
    var accel = force.scale(1.0 / _mass)
    _vel = _vel.add(accel.scale(dt))
    _pos = _pos.add(_vel.scale(dt))
  }

  toString { "pos=%(_pos)  vel=%(_vel)" }
}

// Spawn particles in a ring of radius 5
var particles = []
var count = 8
for (i in 0...count) {
  var angle = i * (Num.tau / count)
  var pos = Vec2.new(angle.cos * 5, angle.sin * 5)
  var vel = Vec2.new(-angle.sin * 1.4, angle.cos * 1.4)
  particles.add(Particle.new(pos, vel, 1.0))
}

// Simulate 20 steps with softened gravity toward origin
var dt = 0.1
var gm = 10.0

for (step in 1..20) {
  for (p in particles) {
    var r2 = p.pos.dot(p.pos)
    var r  = r2.sqrt
    var mag = gm / (r2 + 0.01)
    var dir = p.pos.scale(-1.0 / r)
    p.update(dir.scale(mag), dt)
  }
}

System.print("Final positions after 20 steps (dt=%(dt)):")
for (i in 0...particles.count) {
  System.print("  Particle %(i): %(particles[i])")
}
