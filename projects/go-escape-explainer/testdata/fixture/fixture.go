package fixture

// ReturnedAddress makes the local value reachable after the call.
func ReturnedAddress() *int {
	value := 7
	return &value
}

// CapturedClosure returns a closure that keeps value alive.
func CapturedClosure() func() int {
	value := 11
	return func() int { return value }
}

// LocalOnly uses the value entirely within the call.
func LocalOnly() int {
	value := 13
	return value + 1
}

func LocalPointerOnly() {
	value := 17
	pointer := &value
	_ = pointer
}

func InterfaceReturn() any {
	value := 23
	return value
}
