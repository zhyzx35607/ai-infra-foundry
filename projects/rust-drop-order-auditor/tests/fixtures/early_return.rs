fn early(flag: bool) {
    let outer_guard = acquire_outer();
    {
        let inner_guard = acquire_inner();
        if flag {
            return;
        }
    }
}
