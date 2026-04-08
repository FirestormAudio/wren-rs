// skip: Different error recovery - we don't generate cascade error on line 3
var list = [1, 2]
list[] // expect error
"don't actually want error here, but cascades from above" // expect error
