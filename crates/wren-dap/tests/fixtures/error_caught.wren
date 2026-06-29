var f = Fiber.new {
  var a = [1]
  a[9]
}
f.try()
System.print("recovered")
