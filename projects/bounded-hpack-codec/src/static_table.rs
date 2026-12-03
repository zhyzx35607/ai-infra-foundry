//! RFC 7541 Appendix A's immutable HPACK static table.

/// Return the static table entry for a one-based HPACK index.
///
/// Index zero and indices above 61 are not static-table entries.
pub fn get(index: usize) -> Option<(&'static [u8], &'static [u8])> {
    let entry = match index {
        1 => (b":authority".as_slice(), b"".as_slice()),
        2 => (b":method".as_slice(), b"GET".as_slice()),
        3 => (b":method".as_slice(), b"POST".as_slice()),
        4 => (b":path".as_slice(), b"/".as_slice()),
        5 => (b":path".as_slice(), b"/index.html".as_slice()),
        6 => (b":scheme".as_slice(), b"http".as_slice()),
        7 => (b":scheme".as_slice(), b"https".as_slice()),
        8 => (b":status".as_slice(), b"200".as_slice()),
        9 => (b":status".as_slice(), b"204".as_slice()),
        10 => (b":status".as_slice(), b"206".as_slice()),
        11 => (b":status".as_slice(), b"304".as_slice()),
        12 => (b":status".as_slice(), b"400".as_slice()),
        13 => (b":status".as_slice(), b"404".as_slice()),
        14 => (b":status".as_slice(), b"500".as_slice()),
        15 => (b"accept-charset".as_slice(), b"".as_slice()),
        16 => (b"accept-encoding".as_slice(), b"gzip, deflate".as_slice()),
        17 => (b"accept-language".as_slice(), b"".as_slice()),
        18 => (b"accept-ranges".as_slice(), b"".as_slice()),
        19 => (b"accept".as_slice(), b"".as_slice()),
        20 => (b"access-control-allow-origin".as_slice(), b"".as_slice()),
        21 => (b"age".as_slice(), b"".as_slice()),
        22 => (b"allow".as_slice(), b"".as_slice()),
        23 => (b"authorization".as_slice(), b"".as_slice()),
        24 => (b"cache-control".as_slice(), b"".as_slice()),
        25 => (b"content-disposition".as_slice(), b"".as_slice()),
        26 => (b"content-encoding".as_slice(), b"".as_slice()),
        27 => (b"content-language".as_slice(), b"".as_slice()),
        28 => (b"content-length".as_slice(), b"".as_slice()),
        29 => (b"content-location".as_slice(), b"".as_slice()),
        30 => (b"content-range".as_slice(), b"".as_slice()),
        31 => (b"content-type".as_slice(), b"".as_slice()),
        32 => (b"cookie".as_slice(), b"".as_slice()),
        33 => (b"date".as_slice(), b"".as_slice()),
        34 => (b"etag".as_slice(), b"".as_slice()),
        35 => (b"expect".as_slice(), b"".as_slice()),
        36 => (b"expires".as_slice(), b"".as_slice()),
        37 => (b"from".as_slice(), b"".as_slice()),
        38 => (b"host".as_slice(), b"".as_slice()),
        39 => (b"if-match".as_slice(), b"".as_slice()),
        40 => (b"if-modified-since".as_slice(), b"".as_slice()),
        41 => (b"if-none-match".as_slice(), b"".as_slice()),
        42 => (b"if-range".as_slice(), b"".as_slice()),
        43 => (b"if-unmodified-since".as_slice(), b"".as_slice()),
        44 => (b"last-modified".as_slice(), b"".as_slice()),
        45 => (b"link".as_slice(), b"".as_slice()),
        46 => (b"location".as_slice(), b"".as_slice()),
        47 => (b"max-forwards".as_slice(), b"".as_slice()),
        48 => (b"proxy-authenticate".as_slice(), b"".as_slice()),
        49 => (b"proxy-authorization".as_slice(), b"".as_slice()),
        50 => (b"range".as_slice(), b"".as_slice()),
        51 => (b"referer".as_slice(), b"".as_slice()),
        52 => (b"refresh".as_slice(), b"".as_slice()),
        53 => (b"retry-after".as_slice(), b"".as_slice()),
        54 => (b"server".as_slice(), b"".as_slice()),
        55 => (b"set-cookie".as_slice(), b"".as_slice()),
        56 => (b"strict-transport-security".as_slice(), b"".as_slice()),
        57 => (b"transfer-encoding".as_slice(), b"".as_slice()),
        58 => (b"user-agent".as_slice(), b"".as_slice()),
        59 => (b"vary".as_slice(), b"".as_slice()),
        60 => (b"via".as_slice(), b"".as_slice()),
        61 => (b"www-authenticate".as_slice(), b"".as_slice()),
        _ => return None,
    };
    Some(entry)
}

#[cfg(test)]
mod tests {
    use super::get;

    #[test]
    fn static_table_uses_rfc_one_based_indices() {
        assert_eq!(get(0), None);
        assert_eq!(get(1), Some((&b":authority"[..], &b""[..])));
        assert_eq!(
            get(16),
            Some((&b"accept-encoding"[..], &b"gzip, deflate"[..]))
        );
        assert_eq!(get(54), Some((&b"server"[..], &b""[..])));
        assert_eq!(get(61), Some((&b"www-authenticate"[..], &b""[..])));
        assert_eq!(get(62), None);
    }
}
