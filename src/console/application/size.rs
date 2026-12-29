/// POL-0303-SIZE-DISPLAY：1024 進の GiB か TiB で、小数第 2 位を切り捨てる
pub fn format_size(bytes: u64) -> String {
    const GIB: u128 = 1 << 30;
    const TIB: u128 = 1 << 40;
    let bytes = u128::from(bytes);
    let (unit, name) = if bytes >= TIB { (TIB, "TiB") } else { (GIB, "GiB") };
    let tenths = bytes * 10 / unit;
    format!("{}.{} {name}", tenths / 10, tenths % 10)
}
