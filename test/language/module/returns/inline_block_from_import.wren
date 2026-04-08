import "./inline_block_module" for Guard

System.print(Guard.clamp(3, 1, 5))   // expect: 3
System.print(Guard.clamp(-2, 0, 10)) // expect: 0
System.print(Guard.clamp(99, 0, 10)) // expect: 10
