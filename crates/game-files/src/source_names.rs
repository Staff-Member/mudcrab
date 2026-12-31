//! How file names in mod folders and archives are read before they become asset keys.

use color_eyre::{Result, eyre::bail};

/// Authoring resources are not runtime assets, even when their extension is NIF/DDS/PEX.
pub fn is_authoring_resource(path: &str) -> bool {
    path.replace('\\', "/")
        .split('/')
        .any(|part| part.eq_ignore_ascii_case("calientetools"))
}

/// Recognizes authoring directories in an original source name before canonicalization.
pub fn is_authoring_source_name(name: &str) -> bool {
    let name = name.trim();
    is_authoring_resource(name)
        || (name.contains('%')
            && percent_decode(name).is_ok_and(|path| is_authoring_resource(&path)))
}

/// Decodes `%41`-style escapes.
pub fn percent_decode(input: &str) -> Result<String> {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let Some(hex) = bytes.get(index + 1..index + 3) else {
                bail!("asset path contains invalid percent encoding: {input}");
            };
            let value = std::str::from_utf8(hex)
                .ok()
                .and_then(|value| u8::from_str_radix(value, 16).ok())
                .ok_or_else(|| {
                    color_eyre::eyre::eyre!("asset path contains invalid percent encoding: {input}")
                })?;
            output.push(value);
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(output)
        .map_err(|_| color_eyre::eyre::eyre!("asset path is not valid UTF-8 after decoding"))
}
