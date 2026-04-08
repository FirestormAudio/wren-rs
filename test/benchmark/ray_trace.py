"""Ray Tracer Benchmark — Python version for cross-language comparison."""

import math
import time


class Vec3:
    __slots__ = ('x', 'y', 'z')

    def __init__(self, x, y, z):
        self.x = x
        self.y = y
        self.z = z

    def __add__(self, other):
        return Vec3(self.x + other.x, self.y + other.y, self.z + other.z)

    def __sub__(self, other):
        return Vec3(self.x - other.x, self.y - other.y, self.z - other.z)

    def __mul__(self, s):
        return Vec3(self.x * s, self.y * s, self.z * s)

    def dot(self, other):
        return self.x * other.x + self.y * other.y + self.z * other.z

    def length(self):
        return math.sqrt(self.x * self.x + self.y * self.y + self.z * self.z)

    def normalize(self):
        ln = self.length()
        if ln == 0:
            return self
        return Vec3(self.x / ln, self.y / ln, self.z / ln)

    def reflect(self, normal):
        return self - normal * (2 * self.dot(normal))


class Ray:
    __slots__ = ('origin', 'direction')

    def __init__(self, origin, direction):
        self.origin = origin
        self.direction = direction.normalize()

    def at(self, t):
        return self.origin + self.direction * t


class Hit:
    __slots__ = ('t', 'point', 'normal', 'material')

    def __init__(self, t, point, normal, material):
        self.t = t
        self.point = point
        self.normal = normal
        self.material = material


class Material:
    __slots__ = ('color', 'reflectivity')

    def __init__(self, color, reflectivity=0):
        self.color = color
        self.reflectivity = reflectivity


class Sphere:
    __slots__ = ('center', 'radius', 'material')

    def __init__(self, center, radius, material):
        self.center = center
        self.radius = radius
        self.material = material

    def hit(self, ray, t_min, t_max):
        oc = ray.origin - self.center
        a = ray.direction.dot(ray.direction)
        b = oc.dot(ray.direction)
        c = oc.dot(oc) - self.radius * self.radius
        discriminant = b * b - a * c

        if discriminant < 0:
            return None

        sqrt_d = math.sqrt(discriminant)
        t = (-b - sqrt_d) / a
        if t < t_min or t > t_max:
            t = (-b + sqrt_d) / a
            if t < t_min or t > t_max:
                return None

        point = ray.at(t)
        normal = (point - self.center) * (1 / self.radius)
        return Hit(t, point, normal, self.material)


class Scene:
    def __init__(self):
        self.objects = []

    def add(self, obj):
        self.objects.append(obj)

    def hit(self, ray, t_min, t_max):
        closest = None
        closest_t = t_max

        for obj in self.objects:
            h = obj.hit(ray, t_min, closest_t)
            if h is not None:
                closest = h
                closest_t = h.t

        return closest


class Camera:
    def __init__(self, width, height):
        self.width = width
        self.height = height
        aspect = width / height
        viewport_h = 2
        viewport_w = viewport_h * aspect
        self.origin = Vec3(0, 0, 0)
        self.horizontal = Vec3(viewport_w, 0, 0)
        self.vertical = Vec3(0, viewport_h, 0)
        self.lower_left = (self.origin - self.horizontal * 0.5 -
                           self.vertical * 0.5 - Vec3(0, 0, 1))

    def get_ray(self, u, v):
        d = self.lower_left + self.horizontal * u + self.vertical * v - self.origin
        return Ray(self.origin, d)


class Renderer:
    def __init__(self, scene, camera):
        self.scene = scene
        self.camera = camera
        self.max_depth = 5
        self.sky1 = Vec3(1, 1, 1)
        self.sky2 = Vec3(0.5, 0.7, 1)

    def sky_color(self, ray):
        t = 0.5 * (ray.direction.y + 1)
        return self.sky1 * (1 - t) + self.sky2 * t

    def trace_ray(self, ray, depth):
        if depth <= 0:
            return Vec3(0, 0, 0)

        h = self.scene.hit(ray, 0.001, 1e9)

        if h is None:
            return self.sky_color(ray)

        mat = h.material
        color = mat.color

        if mat.reflectivity > 0:
            reflected = ray.direction.reflect(h.normal)
            bounced = Ray(h.point, reflected)
            reflected_color = self.trace_ray(bounced, depth - 1)
            r = mat.reflectivity
            return color * (1 - r) + reflected_color * r

        light_dir = Vec3(1, 1, -1).normalize()
        diffuse = h.normal.dot(light_dir)
        if diffuse < 0:
            diffuse = 0
        ambient = 0.2
        intensity = ambient + (1 - ambient) * diffuse

        return color * intensity

    def render(self):
        w = self.camera.width
        h = self.camera.height
        checksum = 0.0

        for j in range(h):
            for i in range(w):
                u = i / (w - 1)
                v = j / (h - 1)
                ray = self.camera.get_ray(u, v)
                color = self.trace_ray(ray, self.max_depth)
                checksum += color.x + color.y + color.z

        return checksum


scene = Scene()

scene.add(Sphere(Vec3(0, -100.5, -1), 100,
                 Material(Vec3(0.5, 0.5, 0.5))))

scene.add(Sphere(Vec3(0, 0, -1.2), 0.5,
                 Material(Vec3(0.1, 0.2, 0.8))))

scene.add(Sphere(Vec3(-1, 0, -1), 0.5,
                 Material(Vec3(0.8, 0.8, 0.8), 0.8)))

scene.add(Sphere(Vec3(1, 0, -1), 0.5,
                 Material(Vec3(0.1, 0.8, 0.2))))

scene.add(Sphere(Vec3(0.5, -0.3, -0.6), 0.2,
                 Material(Vec3(0.9, 0.1, 0.1))))

camera = Camera(200, 100)
renderer = Renderer(scene, camera)

start = time.time()
checksum = renderer.render()
rounded = round(checksum * 100) / 100
print(f"checksum: {rounded}")
print(f"elapsed: {time.time() - start}")
