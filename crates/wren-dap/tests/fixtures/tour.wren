import "./tour_helper" for Helper

class Shape {
  construct new(name) {
    _name = name
    _tags = ["a", null, 0.1 + 0.2]
  }
  name { _name }
  describe(prefix) {
    var text = prefix + name
    return text
  }
}

class Square is Shape {
  construct new(side) {
    super("square")
    _side = side
  }
  area { _side * _side }
}

var square = Square.new(3)
var text = square.describe("a ")
var map = {"one": 1, 2: [3], true: square}

var makeCounter = Fn.new {|start|
  var count = start
  return Fn.new {|by|
    count = count + by
    return count
  }
}
var counter = makeCounter.call(10)
counter.call(1)
counter.call(2.5)

var numbers = Fiber.new {
  for (i in 1..2) {
    Fiber.yield(i)
  }
  Fiber.abort("done")
}
numbers.call()
numbers.call()
var error = numbers.try()

var total = 0
for (i in 1..3) total = total + i
while (total > 4) {
  total = total - 1
}
var doubled = [1, 2].map {|x| x * 2 }.toList
if (total == 4) {
  {
    var inner = "shadow"
    var total = 1e100
    System.print("%(inner) %(total)")
  }
}
var functions = []
for (i in 1..2) {
  var j = i
  functions.add(Fn.new { j })
  if (i == 2) {
    var k = i
    if (k == 2) break
  }
}
functions[1].call()
var chosen = total == 4 ? functions[0].call() :
  "no"
var both = total == 4 &&
  text != null
Helper.twice(total)
Helper.missing
