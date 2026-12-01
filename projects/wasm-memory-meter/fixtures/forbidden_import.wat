(module
  (import "env" "secret" (func $secret))
  (func (export "run")
    call $secret))
