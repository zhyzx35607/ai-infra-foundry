fn explicit() {
    let first_guard = acquire_first();
    let second_guard = acquire_second();
    drop(first_guard);
}
