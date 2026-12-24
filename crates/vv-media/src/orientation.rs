#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Orientation([i8; 4]);

impl Default for Orientation {
    fn default() -> Self {
        Self([1, 0, 0, 1])
    }
}

impl Orientation {
    pub(crate) fn from_stream(stream: &ffmpeg_next::Stream<'_>) -> Self {
        stream
            .side_data()
            .find(|side| side.kind() == ffmpeg_next::codec::packet::side_data::Type::DisplayMatrix)
            .and_then(|side| Self::from_bytes(side.data()))
            .unwrap_or_default()
    }

    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; 36] = bytes.get(..36)?.try_into().ok()?;
        let matrix: [i32; 9] = std::array::from_fn(|i| {
            i32::from_ne_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
        });
        if matrix[2] != 0 || matrix[5] != 0 || matrix[8] == 0 {
            return None;
        }
        let sign = f64::from(matrix[8].signum());
        let [a, b, c, d] =
            [matrix[0], matrix[1], matrix[3], matrix[4]].map(|v| f64::from(v) * sign);
        let x = a.hypot(b);
        let y = c.hypot(d);
        if x == 0.0 || y == 0.0 {
            return None;
        }
        let axis = |v: f64| {
            if v.abs() < 0.001 {
                Some(0)
            } else if (v.abs() - 1.0).abs() < 0.001 {
                Some(if v > 0.0 { 1 } else { -1 })
            } else {
                None
            }
        };
        let axes = [axis(a / x)?, axis(b / x)?, axis(c / y)?, axis(d / y)?];
        let [a, b, c, d] = axes;
        (a * c + b * d == 0).then_some(Self(axes))
    }

    /// The one a decoded frame declares itself, like the EXIF tag of a photo.
    pub(crate) fn from_frame(frame: &ffmpeg_next::frame::Video) -> Option<Self> {
        frame
            .side_data(ffmpeg_next::util::frame::side_data::Type::DisplayMatrix)
            .and_then(|side| Self::from_bytes(side.data()))
    }

    pub(crate) fn turn(self) -> vv_core::Turn {
        if self == Self::default() {
            vv_core::Turn::None
        } else if self.0[0] == 0 {
            vv_core::Turn::SwapsSides
        } else {
            vv_core::Turn::SameSize
        }
    }

    pub(crate) fn dimensions(self, width: u32, height: u32) -> (u32, u32) {
        if self.0[0] == 0 {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// The plane turned, its rows `stride` bytes apart. `N`: bytes per sample, 2
    /// for interleaved chroma.
    pub(crate) fn plane<const N: usize>(
        self,
        source: &[u8],
        stride: usize,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        let (width, height) = (width as usize, height as usize);
        let mut result = vec![[0; N]; width * height];
        let [a, b, c, d] = self.0;
        if a == 0 {
            let threads = if width * height < MIN_THREADED_SAMPLES {
                1
            } else {
                THREADS
            };
            let band_rows = width.div_ceil(threads).next_multiple_of(TILE);
            let mut bands = result.chunks_mut(band_rows * height).enumerate();
            let turn = |(i, band): (usize, &mut [[u8; N]])| {
                let row = |x| {
                    let y = if c < 0 { height - 1 - x } else { x };
                    row(source, stride, width, y)
                };
                transpose(row, band, i * band_rows, width, height, b < 0)
            };
            let first = bands.next();
            std::thread::scope(|scope| {
                for band in bands {
                    scope.spawn(move || turn(band));
                }
                if let Some(band) = first {
                    turn(band);
                }
            });
        } else {
            for (y, out) in result.chunks_mut(width).enumerate() {
                let y = if d < 0 { height - 1 - y } else { y };
                let row = row::<N>(source, stride, width, y);
                if a < 0 {
                    for (to, from) in out.iter_mut().zip(row.iter().rev()) {
                        *to = *from;
                    }
                } else {
                    out.copy_from_slice(row);
                }
            }
        }
        result.into_flattened()
    }
}

const TILE: usize = 16;
type Tile<const N: usize> = [[[u8; N]; TILE]; TILE];

/// The threads a large plane is turned on: more of them gain little, and the
/// software decoder wants the cores too.
const THREADS: usize = 4;
/// Samples from which starting threads pays off.
const MIN_THREADED_SAMPLES: usize = 1 << 20;

/// Row `y` of a plane, without the padding: `stride` is in bytes.
fn row<const N: usize>(source: &[u8], stride: usize, width: usize, y: usize) -> &[[u8; N]] {
    let (row, _) = source[y * stride..][..width * N].as_chunks::<N>();
    row
}

/// Writes the output rows from `first_row` on that fit in `result`; `row(x)` is
/// the source row that becomes column `x`.
fn transpose<'a, const N: usize>(
    row: impl Fn(usize) -> &'a [[u8; N]],
    result: &mut [[u8; N]],
    first_row: usize,
    width: usize,
    height: usize,
    from_right: bool,
) {
    let column = |y: usize| if from_right { width - 1 - y } else { y };
    let end_row = first_row + result.len() / height;
    for tile_y in (first_row..end_row).step_by(TILE) {
        for tile_x in (0..height).step_by(TILE) {
            if tile_y + TILE > end_row || tile_x + TILE > height {
                for y in tile_y..(tile_y + TILE).min(end_row) {
                    for x in tile_x..(tile_x + TILE).min(height) {
                        result[(y - first_row) * height + x] = row(x)[column(y)];
                    }
                }
                continue;
            }
            let left = column(tile_y).min(column(tile_y + TILE - 1));
            let mut tile: Tile<N> = [[[0; N]; TILE]; TILE];
            for (i, samples) in tile.iter_mut().enumerate() {
                samples.copy_from_slice(&row(tile_x + i)[left..][..TILE]);
            }
            let tile = transpose_tile(tile);
            for i in 0..TILE {
                let samples = &tile[column(tile_y + i) - left];
                result[(tile_y + i - first_row) * height + tile_x..][..TILE]
                    .copy_from_slice(samples);
            }
        }
    }
}

/// By interleaving the two halves log2(TILE) times: the compiler turns it
/// into SIMD, unlike a copy sample by sample.
#[inline(always)]
fn transpose_tile<const N: usize>(mut tile: Tile<N>) -> Tile<N> {
    const HALF: usize = TILE / 2;
    for _ in 0..TILE.ilog2() {
        let mut next = [[[0; N]; TILE]; TILE];
        for i in 0..HALF {
            for j in 0..HALF {
                next[2 * i][2 * j] = tile[i][j];
                next[2 * i][2 * j + 1] = tile[i + HALF][j];
                next[2 * i + 1][2 * j] = tile[i][j + HALF];
                next[2 * i + 1][2 * j + 1] = tile[i + HALF][j + HALF];
            }
        }
        tile = next;
    }
    tile
}

#[cfg(test)]
#[path = "tests/orientation.rs"]
mod tests;
