(module (import "profiler" "host_call" (func $call (param i32))) (func (export "run") i32.const 1 call $call))
