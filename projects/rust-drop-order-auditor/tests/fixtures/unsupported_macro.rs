fn inspect() {
    let resource = acquire();
    inspect!(resource);
    observe!(resource);
}
