//! The light of layers that were baked before, in files named by all that it depends on.
use crate::{
    job::Job,
    scene::{Light, Scene, Target},
    Places,
};
use anyhow::{Context, Result};
use glam::Vec3;
use sha2::{Digest, Sha256};
use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

pub struct Cache<'a> {
    folder: &'a Path,
    /// Of what all layers have in common.
    common: Sha256,
    /// Texels of each page.
    pages: Vec<usize>,
    targets: usize,
}

pub struct Entry {
    pub pages: Vec<Vec<Vec3>>,
    pub texels: Vec<[usize; 2]>,
}

/// Feeds a hash with numbers.
struct Numbers(Sha256, Vec<u8>);

impl Numbers {
    fn add(&mut self, values: impl IntoIterator<Item = f32>) {
        for v in values {
            self.1.extend(v.to_bits().to_le_bytes());
            if self.1.len() >= 65536 {
                self.0.update(&self.1);
                self.1.clear();
            }
        }
    }
    fn whole(&mut self, values: impl IntoIterator<Item = u32>) {
        self.add(values.into_iter().map(f32::from_bits));
    }
    fn vectors<'a>(&mut self, values: impl IntoIterator<Item = &'a [Vec3; 3]>) {
        self.add(values.into_iter().flatten().flat_map(|v| v.to_array()));
    }
    fn end(mut self) -> Sha256 {
        self.0.update(&self.1);
        self.0
    }
}

impl<'a> Cache<'a> {
    pub fn new(
        folder: &'a Path,
        scene: &Scene,
        targets: &[Target],
        places: &Places,
        job: &Job,
    ) -> Result<Self> {
        fs::create_dir_all(folder).with_context(|| format!("cache {}", folder.display()))?;
        // Another program may work it out differently.
        let program = fs::read(std::env::current_exe()?).context("read this program")?;
        let mut n = Numbers(Sha256::new_with_prefix(Sha256::digest(program)), vec![]);
        n.add([job.texels_per_meter]);
        n.whole([job.samples, job.bounces, u32::from(job.denoise)]);
        n.whole([scene.corners.len() as u32, scene.paints.len() as u32]);
        n.vectors(&scene.corners);
        n.vectors(&scene.normals);
        n.add(scene.uv.iter().flatten().flat_map(|v| v.to_array()));
        n.whole(scene.paint_of.iter().copied());
        for paint in &scene.paints {
            n.add(paint.color.to_array());
            n.whole([
                u32::from(paint.double_sided),
                u32::from(paint.cutout.is_some()),
            ]);
            n.add(paint.cutout.into_iter().flatten());
            let size = paint
                .picture
                .as_ref()
                .map_or([0; 2], |p| [p.width, p.height]);
            n.whole(size);
            if let Some(picture) = &paint.picture {
                let pixels = picture.rgba.as_chunks::<4>().0.iter();
                n.whole(pixels.map(|p| u32::from_le_bytes(*p)));
            }
        }
        for target in targets {
            n.whole([target.corners.len() as u32]);
            n.vectors(&target.corners);
            n.vectors(&target.normals);
            n.add(target.uv.iter().flatten().flat_map(|v| v.to_array()));
        }
        for (page, r) in &places.rects {
            n.whole([*page as u32, r.x, r.y, r.width, r.height]);
        }
        n.whole(places.pages.iter().flat_map(|(w, h)| [*w, *h]));
        Ok(Self {
            folder,
            common: n.end(),
            pages: (places.pages.iter())
                .map(|(w, h)| (w * h) as usize)
                .collect(),
            targets: targets.len(),
        })
    }

    fn file(&self, light: &Light) -> PathBuf {
        let mut hash = self.common.clone();
        hash.update(light.about());
        let mut name = String::new();
        for byte in hash.finalize() {
            let _ = write!(name, "{byte:02x}");
        }
        self.folder.join(name).with_extension("light")
    }

    /// The layer when it was baked before. A file that is not whole counts as none.
    pub fn read(&self, light: &Light) -> Option<Entry> {
        let bytes = fs::read(self.file(light)).ok()?;
        let (counts, pixels) = bytes.split_at_checked(self.targets * 16)?;
        let (numbers, rest) = pixels.as_chunks::<12>();
        if !rest.is_empty() || numbers.len() != self.pages.iter().sum::<usize>() {
            return None;
        }
        let count = |b: &[u8; 8]| u64::from_le_bytes(*b) as usize;
        let counts: Vec<usize> = counts.as_chunks::<8>().0.iter().map(count).collect();
        let mut numbers = numbers.iter().map(|b| {
            let part = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
            Vec3::new(part(0), part(4), part(8))
        });
        Some(Entry {
            pages: (self.pages.iter())
                .map(|&n| numbers.by_ref().take(n).collect())
                .collect(),
            texels: counts.as_chunks::<2>().0.to_vec(),
        })
    }

    pub fn write(&self, light: &Light, pages: &[Vec<Vec3>], texels: &[[usize; 2]]) -> Result<()> {
        let mut bytes: Vec<u8> = (texels.iter().flatten())
            .flat_map(|&n| (n as u64).to_le_bytes())
            .collect();
        for v in pages.iter().flatten() {
            bytes.extend(v.to_array().iter().flat_map(|v| v.to_le_bytes()));
        }
        let file = self.file(light);
        // Under its name only when it is whole.
        let partial = file.with_extension(format!("{}.partial", std::process::id()));
        fs::write(&partial, bytes)
            .and_then(|()| crate::output::rename(&partial, &file))
            .with_context(|| format!("write {}", file.display()))
    }
}
