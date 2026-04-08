// Ray Tracer Benchmark
//
// A small but complete ray tracer that renders a scene with spheres,
// reflections, and diffuse lighting. Exercises:
//   - Classes with operator overloading (Vec3)
//   - Polymorphism (Material types)
//   - Recursion (ray bouncing)
//   - Floating-point math
//   - Method dispatch (hot inner loops)
//   - List building (pixel output)
//   - Closures (material callbacks)

class Vec3 {
  construct new(x, y, z) {
    _x = x
    _y = y
    _z = z
  }

  x { _x }
  y { _y }
  z { _z }

  +(other) { Vec3.new(_x + other.x, _y + other.y, _z + other.z) }
  -(other) { Vec3.new(_x - other.x, _y - other.y, _z - other.z) }
  *(s)     { Vec3.new(_x * s, _y * s, _z * s) }

  dot(other) { _x * other.x + _y * other.y + _z * other.z }

  length { (_x * _x + _y * _y + _z * _z).sqrt }

  normalize {
    var len = length
    if (len == 0) return this
    return Vec3.new(_x / len, _y / len, _z / len)
  }

  reflect(normal) {
    return this - normal * (2 * this.dot(normal))
  }
}

class Ray {
  construct new(origin, direction) {
    _origin = origin
    _direction = direction.normalize
  }

  origin    { _origin }
  direction { _direction }

  at(t) { _origin + _direction * t }
}

class Hit {
  construct new(t, point, normal, material) {
    _t = t
    _point = point
    _normal = normal
    _material = material
  }

  t        { _t }
  point    { _point }
  normal   { _normal }
  material { _material }
}

class Material {
  construct diffuse(color) {
    _color = color
    _reflectivity = 0
  }

  construct reflective(color, reflectivity) {
    _color = color
    _reflectivity = reflectivity
  }

  color        { _color }
  reflectivity { _reflectivity }
}

class Sphere {
  construct new(center, radius, material) {
    _center = center
    _radius = radius
    _material = material
  }

  center   { _center }
  radius   { _radius }
  material { _material }

  hit(ray, tMin, tMax) {
    var oc = ray.origin - _center
    var a = ray.direction.dot(ray.direction)
    var b = oc.dot(ray.direction)
    var c = oc.dot(oc) - _radius * _radius
    var discriminant = b * b - a * c

    if (discriminant < 0) return null

    var sqrtD = discriminant.sqrt
    var t = (-b - sqrtD) / a
    if (t < tMin || t > tMax) {
      t = (-b + sqrtD) / a
      if (t < tMin || t > tMax) return null
    }

    var point = ray.at(t)
    var normal = (point - _center) * (1 / _radius)
    return Hit.new(t, point, normal, _material)
  }
}

class Scene {
  construct new() {
    _objects = []
  }

  add(obj) { _objects.add(obj) }

  hit(ray, tMin, tMax) {
    var closest = null
    var closestT = tMax

    for (obj in _objects) {
      var h = obj.hit(ray, tMin, closestT)
      if (h != null) {
        closest = h
        closestT = h.t
      }
    }

    return closest
  }
}

class Camera {
  construct new(width, height) {
    _width = width
    _height = height
    var aspect = width / height
    _viewportH = 2
    _viewportW = _viewportH * aspect
    _origin = Vec3.new(0, 0, 0)
    _horizontal = Vec3.new(_viewportW, 0, 0)
    _vertical = Vec3.new(0, _viewportH, 0)
    _lowerLeft = _origin - _horizontal * 0.5 - _vertical * 0.5 - Vec3.new(0, 0, 1)
  }

  width  { _width }
  height { _height }

  getRay(u, v) {
    var dir = _lowerLeft + _horizontal * u + _vertical * v - _origin
    return Ray.new(_origin, dir)
  }
}

class Renderer {
  construct new(scene, camera) {
    _scene = scene
    _camera = camera
    _maxDepth = 5
    _sky1 = Vec3.new(1, 1, 1)
    _sky2 = Vec3.new(0.5, 0.7, 1)
  }

  skyColor(ray) {
    var t = 0.5 * (ray.direction.y + 1)
    return _sky1 * (1 - t) + _sky2 * t
  }

  traceRay(ray, depth) {
    if (depth <= 0) return Vec3.new(0, 0, 0)

    var hit = _scene.hit(ray, 0.001, 1e9)

    if (hit == null) return skyColor(ray)

    var mat = hit.material
    var color = mat.color

    if (mat.reflectivity > 0) {
      var reflected = ray.direction.reflect(hit.normal)
      var bounced = Ray.new(hit.point, reflected)
      var reflectedColor = traceRay(bounced, depth - 1)
      var r = mat.reflectivity
      return color * (1 - r) + reflectedColor * r
    }

    // Simple diffuse: light from above-right
    var lightDir = Vec3.new(1, 1, -1).normalize
    var diffuse = hit.normal.dot(lightDir)
    if (diffuse < 0) diffuse = 0
    var ambient = 0.2
    var intensity = ambient + (1 - ambient) * diffuse

    return color * intensity
  }

  render {
    var w = _camera.width
    var h = _camera.height
    var checksum = 0

    for (j in 0...h) {
      for (i in 0...w) {
        var u = i / (w - 1)
        var v = j / (h - 1)
        var ray = _camera.getRay(u, v)
        var color = traceRay(ray, _maxDepth)
        // Accumulate a checksum so the work can't be optimized away
        checksum = checksum + color.x + color.y + color.z
      }
    }

    return checksum
  }
}

// Build the scene: a ground plane (large sphere), 4 colored spheres,
// and 1 reflective sphere.
var scene = Scene.new()

// Ground
scene.add(Sphere.new(
  Vec3.new(0, -100.5, -1), 100,
  Material.diffuse(Vec3.new(0.5, 0.5, 0.5))
))

// Center sphere (diffuse blue)
scene.add(Sphere.new(
  Vec3.new(0, 0, -1.2), 0.5,
  Material.diffuse(Vec3.new(0.1, 0.2, 0.8))
))

// Left sphere (reflective)
scene.add(Sphere.new(
  Vec3.new(-1, 0, -1), 0.5,
  Material.reflective(Vec3.new(0.8, 0.8, 0.8), 0.8)
))

// Right sphere (diffuse green)
scene.add(Sphere.new(
  Vec3.new(1, 0, -1), 0.5,
  Material.diffuse(Vec3.new(0.1, 0.8, 0.2))
))

// Small foreground sphere (diffuse red)
scene.add(Sphere.new(
  Vec3.new(0.5, -0.3, -0.6), 0.2,
  Material.diffuse(Vec3.new(0.9, 0.1, 0.1))
))

// Render at 200x100 — enough work to be meaningful, finishes in <1s
var camera = Camera.new(200, 100)
var renderer = Renderer.new(scene, camera)

var start = System.clock
var checksum = renderer.render
// Round checksum to 2 decimal places for deterministic comparison
var rounded = (checksum * 100).round / 100
System.print("checksum: %(rounded)")
System.print("elapsed: %(System.clock - start)")
