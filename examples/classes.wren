// Classes and Inheritance
//
// Wren has a full class-based object system with single inheritance,
// constructors, methods, getters/setters, operators, and more.

class Animal {
  construct new(name, sound) {
    _name = name
    _sound = sound
  }

  name { _name }
  sound { _sound }

  speak() {
    System.print("%(name) says %(sound)!")
  }

  toString { name }
}

class Dog is Animal {
  construct new(name) {
    super("%(name) the Dog", "Woof")
    _tricks = []
  }

  tricks { _tricks }

  learn(trick) {
    _tricks.add(trick)
    System.print("%(name) learned %(trick)!")
  }

  showOff() {
    if (_tricks.isEmpty) {
      System.print("%(name) doesn't know any tricks yet.")
    } else {
      System.print("%(name) can: %(_tricks.join(", "))")
    }
  }
}

class Cat is Animal {
  construct new(name) {
    super("%(name) the Cat", "Meow")
    _lives = 9
  }

  lives { _lives }

  loseLife() {
    _lives = _lives - 1
    if (_lives > 0) {
      System.print("%(name) has %(_lives) lives left.")
    } else {
      System.print("%(name) is out of lives!")
    }
  }
}

// --- Demo ---

System.print("=== Animal Kingdom ===\n")

var rex = Dog.new("Rex")
rex.speak()
rex.learn("sit")
rex.learn("shake")
rex.learn("roll over")
rex.showOff()

System.print()

var whiskers = Cat.new("Whiskers")
whiskers.speak()
whiskers.loseLife()
whiskers.loseLife()
System.print("%(whiskers.name) has %(whiskers.lives) lives remaining.")

System.print()

// Polymorphism — all animals can speak
var animals = [Dog.new("Buddy"), Cat.new("Luna"), Dog.new("Max")]
System.print("Roll call:")
for (animal in animals) {
  System.write("  ")
  animal.speak()
}
