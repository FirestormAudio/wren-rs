// skip: Different error recovery - we don't generate cascade error on line 3
class Foo {
  static // expect error
  method {} // expect error
}

// The second error is cascaded.
