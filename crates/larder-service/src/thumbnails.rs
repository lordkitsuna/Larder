//! Thumbnails of images (D-030): made on demand from a file's content, at
//! most a few at once, and cached on disk under `<data>/thumbnails` by
//! content hash and size, so copies and versions with the same content share
//! one. A file that can't be decoded gets an empty cache file, so it is tried
//! once, and a blank thumbnail (a grey square) instead of an error, so the
//! browser logs no failed request. The maintenance
//! sweep drops thumbnails no version's content has.

use std::fs;
use std::io;
use std::io::Cursor;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use futures::StreamExt;
use image::DynamicImage;
use image::ImageDecoder;
use image::ImageReader;
use image::Limits;
use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_db::Database;
use larder_db::UserRecord;
use larder_store::ChunkStore;
use tokio::sync::Semaphore;

use crate::FilesError;
use crate::downloads::file_download;

/// Thumbnails made at once; more requests wait their turn.
const AT_ONCE: usize = 2;

/// Files larger than this get no thumbnail.
pub const THUMBNAIL_SOURCE_LIMIT: u64 = 64 << 20;

/// Decoding stops at images wider or taller than this, or needing more
/// memory than `MAX_ALLOC`.
const MAX_SIDE: u32 = 16_384;
const MAX_ALLOC: u64 = 512 << 20;

/// The sizes thumbnails come in: the longer side, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbnailSize {
    /// For the folder table's icons.
    Small,
    /// For the grid view.
    Large,
}

impl ThumbnailSize {
    pub fn pixels(self) -> u32 {
        match self {
            Self::Small => 64,
            Self::Large => 256,
        }
    }

    /// The size with `pixels` as its longer side.
    pub fn from_pixels(pixels: u32) -> Option<Self> {
        [Self::Small, Self::Large]
            .into_iter()
            .find(|size| size.pixels() == pixels)
    }
}

/// A thumbnail, as JPEG or (for images with transparency) PNG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumbnail {
    pub bytes: Vec<u8>,
    pub media_type: &'static str,
    /// Names the content and size: equal tags, equal thumbnails.
    pub etag: String,
    /// Whether this is the blank stand-in for an image that has none.
    pub blank: bool,
}

/// The blank thumbnail's colour: a light grey square.
const BLANK_GREY: [u8; 3] = [0xe4, 0xe7, 0xeb];

/// The thumbnail cache and the limit on thumbnails made at once.
#[derive(Debug, Clone)]
pub struct Thumbnails {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    dir: PathBuf,
    tmp: PathBuf,
    permits: Semaphore,
    next_temp: AtomicU64,
}

impl Thumbnails {
    /// Opens (creating if needed) the cache under `<data_dir>/thumbnails` and
    /// deletes temp files left by a crash.
    pub fn open(data_dir: &Path) -> io::Result<Self> {
        let dir = data_dir.join("thumbnails");
        let tmp = dir.join("tmp");
        fs::create_dir_all(&tmp)?;
        for entry in fs::read_dir(&tmp)? {
            fs::remove_file(entry?.path())?;
        }
        Ok(Self {
            inner: Arc::new(Inner {
                dir,
                tmp,
                permits: Semaphore::new(AT_ONCE),
                next_temp: AtomicU64::new(0),
            }),
        })
    }

    fn path(&self, hash: &[u8; 32], size: ThumbnailSize) -> PathBuf {
        let hex = blake3::Hash::from_bytes(*hash).to_hex();
        self.inner
            .dir
            .join(size.pixels().to_string())
            .join(&hex[..2])
            .join(hex.as_str())
    }

    /// The cached thumbnail: `Some(None)` if the file had none.
    fn cached(&self, hash: &[u8; 32], size: ThumbnailSize) -> io::Result<Option<Option<Vec<u8>>>> {
        match fs::read(self.path(hash, size)) {
            Ok(bytes) if bytes.is_empty() => Ok(Some(None)),
            Ok(bytes) => Ok(Some(Some(bytes))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Caches `bytes` (empty: no thumbnail) through a temp file and a rename.
    fn store(&self, hash: &[u8; 32], size: ThumbnailSize, bytes: &[u8]) -> io::Result<()> {
        let path = self.path(hash, size);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temp = self.inner.tmp.join(format!(
            "{}-{}",
            std::process::id(),
            self.inner.next_temp.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&temp, bytes)?;
        fs::rename(&temp, &path)
    }

    /// The content hashes that have a cached thumbnail of some size.
    pub fn hashes(&self) -> io::Result<Vec<[u8; 32]>> {
        let mut hashes = Vec::new();
        for size in [ThumbnailSize::Small, ThumbnailSize::Large] {
            let dir = self.inner.dir.join(size.pixels().to_string());
            let prefixes = match fs::read_dir(&dir) {
                Ok(prefixes) => prefixes,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for prefix in prefixes {
                for file in fs::read_dir(prefix?.path())? {
                    let name = file?.file_name();
                    if let Some(hash) = name
                        .to_str()
                        .and_then(|name| blake3::Hash::from_hex(name).ok())
                    {
                        hashes.push(*hash.as_bytes());
                    }
                }
            }
        }
        hashes.sort_unstable();
        hashes.dedup();
        Ok(hashes)
    }

    /// Deletes the thumbnails of `hash`; returns how many there were.
    pub fn remove(&self, hash: &[u8; 32]) -> io::Result<u64> {
        let mut removed = 0;
        for size in [ThumbnailSize::Small, ThumbnailSize::Large] {
            match fs::remove_file(self.path(hash, size)) {
                Ok(()) => removed += 1,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(removed)
    }
}

/// The thumbnail of the file at `path`; `None` if it is not an image type
/// the server decodes. An image too large or not decodable gets the blank
/// thumbnail.
pub async fn thumbnail(
    database: &Database,
    store: &Arc<ChunkStore>,
    thumbnails: &Thumbnails,
    user: &UserRecord,
    library: LibraryId,
    path: &EntryPath,
    size: ThumbnailSize,
) -> Result<Option<Thumbnail>, FilesError> {
    let file = file_download(database, user, library, path, None, None).await?;
    if !larder_core::has_thumbnail(&file.name) {
        return Ok(None);
    }
    let hash = file.content_hash;
    let etag = format!(
        "\"t{}-{}\"",
        size.pixels(),
        blake3::Hash::from_bytes(hash).to_hex()
    );
    if file.size > THUMBNAIL_SOURCE_LIMIT {
        return Ok(Some(blank(etag, size)));
    }
    let bytes = match cached(thumbnails, hash, size).await? {
        Some(bytes) => bytes,
        None => {
            let _permit = thumbnails
                .inner
                .permits
                .acquire()
                .await
                .map_err(|error| FilesError::Storage(error.to_string()))?;
            // Another request may have made it while this one waited.
            match cached(thumbnails, hash, size).await? {
                Some(bytes) => bytes,
                None => {
                    let mut source =
                        Vec::with_capacity(usize::try_from(file.size).unwrap_or_default());
                    let mut stream = std::pin::pin!(file.stream(Arc::clone(store), 0..file.size));
                    while let Some(piece) = stream.next().await {
                        source.extend(piece.map_err(storage)?);
                    }
                    let thumbnails = thumbnails.clone();
                    tokio::task::spawn_blocking(move || {
                        let bytes = render(&source, size.pixels());
                        thumbnails.store(&hash, size, bytes.as_deref().unwrap_or_default())?;
                        Ok::<_, io::Error>(bytes)
                    })
                    .await
                    .map_err(|error| FilesError::Storage(error.to_string()))?
                    .map_err(storage)?
                }
            }
        }
    };
    Ok(Some(match bytes {
        Some(bytes) => Thumbnail {
            media_type: if bytes.starts_with(b"\x89PNG") {
                "image/png"
            } else {
                "image/jpeg"
            },
            etag,
            bytes,
            blank: false,
        },
        None => blank(etag, size),
    }))
}

fn blank(etag: String, size: ThumbnailSize) -> Thumbnail {
    static SMALL: OnceLock<Vec<u8>> = OnceLock::new();
    static LARGE: OnceLock<Vec<u8>> = OnceLock::new();
    let cell = match size {
        ThumbnailSize::Small => &SMALL,
        ThumbnailSize::Large => &LARGE,
    };
    let bytes = cell.get_or_init(|| {
        let side = size.pixels();
        let mut out = Vec::new();
        // Encoding a one-colour square in memory does not fail.
        let _ = image::RgbImage::from_pixel(side, side, image::Rgb(BLANK_GREY))
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png);
        out
    });
    Thumbnail {
        bytes: bytes.clone(),
        media_type: "image/png",
        etag,
        blank: true,
    }
}

/// Reads the cache on a blocking thread.
async fn cached(
    thumbnails: &Thumbnails,
    hash: [u8; 32],
    size: ThumbnailSize,
) -> Result<Option<Option<Vec<u8>>>, FilesError> {
    let thumbnails = thumbnails.clone();
    tokio::task::spawn_blocking(move || thumbnails.cached(&hash, size))
        .await
        .map_err(|error| FilesError::Storage(error.to_string()))?
        .map_err(storage)
}

fn storage(error: io::Error) -> FilesError {
    FilesError::Storage(error.to_string())
}

/// Decodes `source`, turns it upright, fits it in `pixels` square and
/// encodes it: PNG if it has transparency, else JPEG. `None` if it can't be
/// decoded within the limits.
fn render(source: &[u8], pixels: u32) -> Option<Vec<u8>> {
    let mut reader = ImageReader::new(Cursor::new(source))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    if image.width() > pixels || image.height() > pixels {
        image = image.thumbnail(pixels, pixels);
    }
    let mut out = Vec::new();
    if image.color().has_alpha() {
        image
            .to_rgba8()
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .ok()?;
    } else {
        JpegEncoder::new_with_quality(&mut out, 82)
            .encode_image(&image.to_rgb8())
            .ok()?;
    }
    Some(out)
}

/// Deletes cached thumbnails whose content no file version has.
pub async fn sweep_thumbnails(
    database: &Database,
    thumbnails: &Thumbnails,
) -> Result<u64, crate::MaintenanceError> {
    let all = {
        let thumbnails = thumbnails.clone();
        tokio::task::spawn_blocking(move || thumbnails.hashes())
            .await
            .map_err(io::Error::other)??
    };
    let mut removed = 0;
    for batch in all.chunks(1000) {
        let unused = database.content_hashes_without_versions(batch).await?;
        let thumbnails = thumbnails.clone();
        removed += tokio::task::spawn_blocking(move || {
            unused.iter().try_fold(0, |count, hash| {
                Ok::<_, io::Error>(count + thumbnails.remove(hash)?)
            })
        })
        .await
        .map_err(io::Error::other)??;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::render;

    fn png(width: u32, height: u32, alpha: bool) -> Vec<u8> {
        let image = if alpha {
            image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                width,
                height,
                image::Rgba([10, 20, 30, 128]),
            ))
        } else {
            image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                width,
                height,
                image::Rgb([200, 100, 50]),
            ))
        };
        let mut out = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("the PNG encodes");
        out
    }

    fn size_of(bytes: &[u8]) -> (u32, u32) {
        let image = image::load_from_memory(bytes).expect("the thumbnail decodes");
        (image.width(), image.height())
    }

    #[test]
    fn fits_the_box_and_keeps_transparency() {
        let thumb = render(&png(400, 200, false), 64).expect("a thumbnail");
        assert!(
            thumb.starts_with(&[0xFF, 0xD8]),
            "opaque images become JPEG"
        );
        assert_eq!(size_of(&thumb), (64, 32));
        let thumb = render(&png(100, 300, true), 64).expect("a thumbnail");
        assert!(thumb.starts_with(b"\x89PNG"), "transparency stays PNG");
        assert_eq!(size_of(&thumb), (21, 64));
        let thumb = render(&png(20, 10, false), 256).expect("a thumbnail");
        assert_eq!(size_of(&thumb), (20, 10), "small images are not enlarged");
    }

    #[test]
    fn junk_and_huge_images_have_none() {
        assert_eq!(render(b"not an image at all", 64), None);
        let mut header = png(1, 1, false);
        // Claim a 100000 x 100000 image in the IHDR chunk.
        header[16..20].copy_from_slice(&100_000_u32.to_be_bytes());
        header[20..24].copy_from_slice(&100_000_u32.to_be_bytes());
        assert_eq!(render(&header, 64), None);
    }

    #[test]
    fn the_blank_is_a_grey_square() {
        for size in [super::ThumbnailSize::Small, super::ThumbnailSize::Large] {
            let blank = super::blank(String::new(), size);
            let image = image::load_from_memory(&blank.bytes).expect("it decodes");
            assert_eq!(
                (image.width(), image.height()),
                (size.pixels(), size.pixels())
            );
            assert_eq!(image.to_rgb8().get_pixel(3, 3).0, super::BLANK_GREY);
        }
    }
}
