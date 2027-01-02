// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use candle_core::{DType, Device, Error, Result, Shape, Tensor, bail};
use candle_nn::VarBuilder;
use candle_nn::var_builder::SimpleBackend;
use serde_json::Value;

const LENGTH_FIELD: u64 = 8;
const MAX_HEADER: u64 = 100_000_000;
const METADATA_KEY: &str = "__metadata__";
const READ_AT_ONCE: usize = 1 << 16;

#[derive(Debug)]
struct Entry {
    dtype: String,
    shape: Vec<usize>,
    data_offsets: (u64, u64),
}

#[derive(Debug)]
struct OneTensorAtATime {
    file: Mutex<File>,
    data_start: u64,
    entries: HashMap<String, Entry>,
}

pub fn var_builder(path: &Path, device: &Device) -> Result<VarBuilder<'static>> {
    Ok(VarBuilder::from_backend(Box::new(OneTensorAtATime::open(path)?), DType::F32, device.clone()))
}

impl Entry {
    fn parse(v: &Value) -> Option<Self> {
        let sizes = v["shape"].as_array()?;
        let [start, end] = v["data_offsets"].as_array()?.as_slice() else { return None };
        Some(Self {
            dtype: v["dtype"].as_str()?.to_ascii_lowercase(),
            shape: sizes.iter().map(|d| usize::try_from(d.as_u64()?).ok()).collect::<Option<_>>()?,
            data_offsets: (start.as_u64()?, end.as_u64()?),
        })
    }
}

impl OneTensorAtATime {
    fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let file_len = file.metadata()?.len();
        let mut length = [0u8; LENGTH_FIELD as usize];
        file.read_exact(&mut length)?;
        let header_len = u64::from_le_bytes(length);
        if header_len > MAX_HEADER.min(file_len.saturating_sub(LENGTH_FIELD)) {
            bail!("the model file is damaged: its header is {header_len} bytes long");
        }
        let mut header = Vec::new();
        file.by_ref().take(header_len).read_to_end(&mut header)?;
        let mut fields: serde_json::Map<String, Value> = serde_json::from_slice(&header).map_err(Error::wrap)?;
        fields.remove(METADATA_KEY);
        let data_start = LENGTH_FIELD + header_len;
        let mut entries = HashMap::with_capacity(fields.len());
        for (name, field) in fields {
            let Some(entry) = Entry::parse(&field) else { bail!("the model file is damaged: tensor {name} isn't described") };
            let (start, end) = entry.data_offsets;
            if start > end || end > file_len - data_start {
                bail!("the model file is damaged: tensor {name} reaches past its end");
            }
            entries.insert(name, entry);
        }
        Ok(Self { file: Mutex::new(file), data_start, entries })
    }

    fn read(&self, name: &str, device: &Device) -> Result<Tensor> {
        let Some(entry) = self.entries.get(name) else { bail!("the model file has no tensor {name}") };
        let dtype: DType = entry.dtype.parse().map_err(Error::wrap)?;
        let (start, end) = entry.data_offsets;
        let values = entry.shape.iter().try_fold(1usize, |n, d| n.checked_mul(*d));
        let bytes = values.and_then(|n| n.checked_mul(dtype.size_in_bytes()));
        let (Some(values), Some(bytes)) = (values, bytes) else { bail!("the model file is damaged: tensor {name} is too large") };
        if bytes as u64 != end - start {
            bail!("the model file is damaged: tensor {name} has {} bytes, not {bytes}", end - start);
        }
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        file.seek(SeekFrom::Start(self.data_start + start))?;
        if dtype == DType::F32 {
            return Tensor::from_vec(read_f32(&mut *file, values)?, entry.shape.as_slice(), device);
        }
        let mut raw = vec![0u8; bytes];
        file.read_exact(&mut raw)?;
        Tensor::from_raw_buffer(&raw, dtype, &entry.shape, device)
    }
}

fn read_f32(from: &mut impl Read, values: usize) -> Result<Vec<f32>> {
    let mut out = Vec::with_capacity(values);
    let mut buf = vec![0u8; READ_AT_ONCE];
    while out.len() < values {
        let part = &mut buf[..((values - out.len()) * size_of::<f32>()).min(READ_AT_ONCE)];
        from.read_exact(part)?;
        out.extend(part.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)));
    }
    Ok(out)
}

impl SimpleBackend for OneTensorAtATime {
    fn get(&self, shape: Shape, name: &str, _: candle_nn::Init, dtype: DType, device: &Device) -> Result<Tensor> {
        let tensor = self.get_unchecked(name, dtype, device)?;
        if tensor.shape() != &shape {
            bail!("{name} is {:?}, expected {shape:?}", tensor.shape());
        }
        Ok(tensor)
    }

    fn get_unchecked(&self, name: &str, dtype: DType, device: &Device) -> Result<Tensor> {
        self.read(name, device)?.to_dtype(dtype)
    }

    fn contains_tensor(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn bits(t: &Tensor) -> Vec<u32> {
        t.flatten_all().unwrap().to_vec1::<f32>().unwrap().iter().map(|x| x.to_bits()).collect()
    }

    #[test]
    fn tensors_read_one_at_a_time_are_candles_bit_for_bit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.safetensors");
        let longer_than_one_read = READ_AT_ONCE / 4 + 7;
        let random = Tensor::randn(0f32, 1.0, (3, longer_than_one_read), &Device::Cpu).unwrap();
        let tensors = BTreeMap::from([
            ("half".to_string(), random.to_dtype(DType::F16).unwrap()),
            ("ids".to_string(), Tensor::arange(0i64, 9, &Device::Cpu).unwrap()),
            ("random".to_string(), random),
            ("none".to_string(), Tensor::zeros((0, 4), DType::F32, &Device::Cpu).unwrap()),
        ]);
        candle_core::safetensors::save(&tensors.clone().into_iter().collect(), &path).unwrap();
        let whole = VarBuilder::from_buffered_safetensors(std::fs::read(&path).unwrap(), DType::F32, &Device::Cpu).unwrap();
        let single = var_builder(&path, &Device::Cpu).unwrap();
        for (name, t) in &tensors {
            let (a, b) = (whole.get(t.shape(), name).unwrap(), single.get(t.shape(), name).unwrap());
            assert_eq!(bits(&a), bits(&b), "{name}");
        }
        assert!(single.contains_tensor("random") && !single.contains_tensor("missing"));
        assert!(single.get((1, 2), "random").is_err(), "another shape than the model's");
        assert!(single.get((1, 2), "missing").is_err());
    }

    #[test]
    fn damaged_files_are_refused_before_allocating() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.safetensors");
        let write = |header_len: u64, header: &str, data: &[u8]| {
            std::fs::write(&path, [&header_len.to_le_bytes(), header.as_bytes(), data].concat()).unwrap();
        };
        write(u64::MAX, "{}", &[]);
        assert!(var_builder(&path, &Device::Cpu).is_err(), "a header longer than the file");
        for (shape, offsets) in [("[2]", "[0,16]"), ("[2]", "[8,0]"), ("[9223372036854775807,8]", "[0,8]"), ("[3]", "[0,8]")] {
            let header = format!(r#"{{"__metadata__":{{"format":"pt"}},"x":{{"dtype":"F32","shape":{shape},"data_offsets":{offsets}}}}}"#);
            write(header.len() as u64, &header, &[0; 8]);
            let read = var_builder(&path, &Device::Cpu).and_then(|vb| vb.get_unchecked("x"));
            assert!(read.is_err(), "{shape} at {offsets}");
        }
    }
}
