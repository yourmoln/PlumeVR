//! Borrow the top-level JSON tokens. Replace only external_drivers so unrelated
//! fields (including large JSON numbers, whitespace and escapes) survive verbatim.
use anyhow::{Context, Result, ensure};
use serde::de::{Deserializer, Error, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::{collections::BTreeMap, fmt, path::PathBuf};

pub(crate) const DRIVER: &str = "alvr_server";
pub(crate) const MANIFEST: &str = "driver.vrdrivermanifest";

type Fields<'a> = BTreeMap<String, &'a RawValue>;

struct UniqueFields;
impl<'a> Visitor<'a> for UniqueFields {
    type Value = Fields<'a>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON object with unique keys")
    }

    fn visit_map<M: MapAccess<'a>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut fields = Fields::new();
        while let Some((key, value)) = map.next_entry()? {
            if fields.insert(key, value).is_some() {
                return Err(M::Error::custom("duplicate OpenVR JSON key"));
            }
        }
        Ok(fields)
    }
}

fn parse(bytes: &[u8]) -> Result<Fields<'_>> {
    let mut parser = serde_json::Deserializer::from_slice(bytes);
    let fields = parser.deserialize_map(UniqueFields)?;
    parser.end()?;
    Ok(fields)
}

pub(crate) fn manifest(bytes: &[u8], own: bool) -> Result<String> {
    let fields = parse(bytes)?;
    let name: String =
        serde_json::from_str(fields.get("name").context("missing driver name")?.get())?;
    ensure!(
        !name.is_empty() && !name.contains('\0'),
        "invalid driver name"
    );
    if own {
        ensure!(
            name == DRIVER,
            "expected driver name {DRIVER}, found {name:?}"
        );
        if let Some(directory) = fields.get("directory") {
            ensure!(
                serde_json::from_str::<String>(directory.get())?.is_empty(),
                "driver manifest redirects outside the managed layout"
            );
        }
        if let Some(value) = fields.get("resourceOnly") {
            ensure!(
                !serde_json::from_str::<bool>(value.get())?,
                "resource-only driver"
            );
        }
    }
    Ok(name)
}

pub(crate) struct Registry<'a> {
    pub bytes: &'a [u8],
    pub runtime: Option<PathBuf>,
    pub drivers: Vec<PathBuf>,
    token: Option<&'a RawValue>,
}

fn paths(value: Option<&&RawValue>) -> Result<Vec<PathBuf>> {
    let Some(raw) = value else {
        return Ok(Vec::new());
    };
    let items: Option<Vec<String>> = serde_json::from_str(raw.get())?;
    Ok(items
        .unwrap_or_default()
        .into_iter()
        .map(PathBuf::from)
        .collect())
}

impl<'a> Registry<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        // ALVR's registry reader decodes a UTF-8 BOM, while its separate
        // driver manifest reader feeds the entire file directly to serde_json.
        let fields = parse(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))?;
        if let Some(id) = fields.get("jsonid") {
            ensure!(
                serde_json::from_str::<String>(id.get())? == "vrpathreg",
                "unexpected OpenVR jsonid"
            );
        }
        if let Some(version) = fields.get("version") {
            ensure!(
                serde_json::from_str::<u64>(version.get())? == 1,
                "unsupported OpenVR path registry version"
            );
        }
        ensure!(
            fields.contains_key("jsonid")
                || fields.contains_key("runtime")
                || fields.contains_key("external_drivers"),
            "unrecognized OpenVR path registry"
        );
        let runtime = paths(fields.get("runtime"))
            .context("invalid runtime")?
            .into_iter()
            .next();
        let drivers = paths(fields.get("external_drivers")).context("invalid external_drivers")?;
        Ok(Self {
            bytes,
            runtime,
            drivers,
            token: fields.get("external_drivers").copied(),
        })
    }

    pub fn edit(&self, drivers: &[PathBuf]) -> Result<Vec<u8>> {
        let mut output = self.bytes.to_vec();
        let json = serde_json::to_vec(drivers)?;
        if let Some(token) = self.token {
            // Borrowed RawValue points directly into the parsed source.
            let start = token.get().as_ptr() as usize - self.bytes.as_ptr() as usize;
            output.splice(start..start + token.get().len(), json);
        } else {
            let end = output
                .iter()
                .rposition(|&b| b == b'}')
                .context("invalid path registry")?;
            output.splice(
                end..end,
                b",\"external_drivers\":".iter().copied().chain(json),
            );
        }
        ensure!(
            output.len() <= 1 << 20,
            "updated path registry exceeds 1 MiB"
        );
        ensure!(
            Self::verify(&output, drivers)?,
            "unable to verify new driver paths"
        );
        Ok(output)
    }

    fn verify(bytes: &[u8], expected: &[PathBuf]) -> Result<bool> {
        Ok(Registry::parse(bytes)?.drivers == expected)
    }
}
