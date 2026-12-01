(module
  (memory (export "memory") 1 2)
  (func (export "run") (result i32)
    i32.const 1
    memory.grow
    drop
    i32.const 7))
