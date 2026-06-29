var worker = Fiber.new {
  var x = 42
  System.print(x)
}
worker.call()
System.print("done")
