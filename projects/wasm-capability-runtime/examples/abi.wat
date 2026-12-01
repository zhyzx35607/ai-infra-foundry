;; Component ABI contract (pseudo-WAT source): tools export `run(string)->string`.
;; Concrete components should be built with wit-component/wit-bindgen. This
;; textual example is provided as a readable ABI reference, not a prebuilt binary.
(component
  (type $run (func (param "input" string) (result string)))
  (export "run" (func $run)))
