#[cfg(feature = "embed-assets")]
include!(concat!(env!("OUT_DIR"), "/vitreo_assets.rs"));

#[cfg(not(feature = "embed-assets"))]
static FILES: &[(&str, &[u8])] = &[];

pub(crate) fn find(path: &str) -> Option<&'static [u8]> {
    if FILES.is_empty() {
        return None;
    }
    let path: std::borrow::Cow<'_, str> = if path.contains('\\') {
        path.replace('\\', "/").into()
    } else {
        path.into()
    };
    let path = path.trim_start_matches("./");
    FILES
        .binary_search_by(|(name, _)| name.cmp(&path))
        .ok()
        .map(|index| FILES[index].1)
}

#[cfg(all(test, feature = "embed-assets"))]
mod tests {
    use super::*;

    #[test]
    fn generated_assets_are_sorted_and_resolvable() {
        assert!(!FILES.is_empty());
        assert!(FILES.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for &(name, bytes) in FILES {
            assert_eq!(find(name).unwrap().as_ptr(), bytes.as_ptr());
            assert_eq!(
                find(&format!("./{}", name.replace('/', "\\"))).unwrap().as_ptr(),
                bytes.as_ptr()
            );
        }
        assert!(find("assets/does-not-exist.png").is_none());
    }
}
