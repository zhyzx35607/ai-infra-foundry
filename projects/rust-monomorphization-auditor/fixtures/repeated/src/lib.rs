fn identity<T>(value: T) -> T { value }
pub fn run() {
    let _a = identity::<u8>(1);
    let _b = identity::<u8>(2);
    let _c = identity::<String>(String::new());
}
