fn nested() {
    let outer_guard = acquire_outer();
    {
        let inner_guard = acquire_inner();
    }
}
