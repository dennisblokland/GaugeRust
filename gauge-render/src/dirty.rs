//! Coarse damage tracking on a grid of 16×16 tiles, for the built-in gauges'
//! partial redraw. A tile set is cheap to mark, union and turn back into a
//! few rects, and it follows diagonal shapes (needles, arcs) much more
//! tightly than a single bounding box.

use crate::composite::IRect;

const TILE: i32 = 16;
/// More rects than this are merged down: each one costs a copy and a texture
/// upload call.
const MAX_RECTS: usize = 16;

/// The set of `TILE`-sized tiles of a `width`×`height` frame that were drawn into.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirtyTiles {
	width: i32,
	height: i32,
	cols: usize,
	rows: usize,
	bits: Vec<bool>,
}

impl DirtyTiles {
	pub fn new(width: u32, height: u32) -> Self {
		let (w, h) = (width as i32, height as i32);
		let cols = (w + TILE - 1) / TILE;
		let rows = (h + TILE - 1) / TILE;
		Self {
			width: w,
			height: h,
			cols: cols as usize,
			rows: rows as usize,
			bits: vec![false; (cols * rows) as usize],
		}
	}

	/// True for a tracker made for a frame of this size.
	pub fn fits(&self, width: u32, height: u32) -> bool {
		self.width == width as i32 && self.height == height as i32
	}

	pub fn is_empty(&self) -> bool {
		!self.bits.iter().any(|&b| b)
	}

	/// Marks every tile `r` touches (the part inside the frame).
	pub fn add(&mut self, r: IRect) {
		let Some(r) = r.clamp_to(self.width as u32, self.height as u32) else {
			return;
		};
		let (c0, c1) = ((r.x0 / TILE) as usize, ((r.x1 + TILE - 1) / TILE) as usize);
		for row in (r.y0 / TILE) as usize..((r.y1 + TILE - 1) / TILE) as usize {
			self.bits[row * self.cols + c0..row * self.cols + c1].fill(true);
		}
	}

	/// Adds every tile of `other` (a tracker for the same frame size).
	pub fn add_all(&mut self, other: &DirtyTiles) {
		debug_assert_eq!((self.width, self.height), (other.width, other.height));
		for (a, &b) in self.bits.iter_mut().zip(&other.bits) {
			*a |= b;
		}
	}

	/// The marked tiles as rects clipped to the frame: horizontal runs per
	/// tile row, stacked where consecutive rows have the same run, then the
	/// cheapest neighbours merged until at most `MAX_RECTS` are left.
	pub fn rects(&self) -> Vec<IRect> {
		let mut rects: Vec<IRect> = Vec::new();
		// Rects that end on the previous tile row, so the next row can extend them.
		let mut open: Vec<usize> = Vec::new();
		for row in 0..self.rows {
			let bits = &self.bits[row * self.cols..][..self.cols];
			let (y0, y1) = (row as i32 * TILE, ((row as i32 + 1) * TILE).min(self.height));
			let mut next_open = Vec::new();
			let mut c = 0;
			while c < self.cols {
				if !bits[c] {
					c += 1;
					continue;
				}
				let start = c;
				while c < self.cols && bits[c] {
					c += 1;
				}
				let (x0, x1) = (start as i32 * TILE, (c as i32 * TILE).min(self.width));
				match open.iter().find(|&&i| rects[i].x0 == x0 && rects[i].x1 == x1) {
					Some(&i) => {
						rects[i].y1 = y1;
						next_open.push(i);
					}
					None => {
						next_open.push(rects.len());
						rects.push(IRect { x0, y0, x1, y1 });
					}
				}
			}
			open = next_open;
		}
		rects.sort_by_key(|r| (r.y0, r.x0));
		while rects.len() > MAX_RECTS {
			// Merge the pair of list neighbours whose bounding box wastes the
			// fewest pixels. Neighbours in (y, x) order are close on screen.
			let waste = |a: IRect, b: IRect| {
				let overlap = a.intersect(b).map_or(0, |o| o.area());
				a.union(b).area() + overlap - a.area() - b.area()
			};
			let i = (0..rects.len() - 1).min_by_key(|&i| waste(rects[i], rects[i + 1])).expect("more than one rect");
			rects[i] = rects[i].union(rects[i + 1]);
			rects.remove(i + 1);
		}
		rects
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn covered(rects: &[IRect], x: i32, y: i32) -> bool {
		rects.iter().any(|r| x >= r.x0 && x < r.x1 && y >= r.y0 && y < r.y1)
	}

	#[test]
	fn rects_cover_what_was_marked_and_stay_in_frame() {
		let mut t = DirtyTiles::new(100, 70);
		assert!(t.is_empty());
		assert!(t.rects().is_empty());
		let marks = [
			IRect { x0: -5, y0: -5, x1: 3, y1: 3 },
			IRect { x0: 40, y0: 20, x1: 41, y1: 50 },
			IRect { x0: 90, y0: 60, x1: 200, y1: 200 },
		];
		for r in marks {
			t.add(r);
		}
		let rects = t.rects();
		for r in &rects {
			assert!(r.x0 >= 0 && r.y0 >= 0 && r.x1 <= 100 && r.y1 <= 70, "{r:?}");
		}
		for m in marks {
			let m = m.clamp_to(100, 70).unwrap();
			for y in m.y0..m.y1 {
				for x in m.x0..m.x1 {
					assert!(covered(&rects, x, y), "({x}, {y})");
				}
			}
		}
		// The vertical line spans tile rows 1..4 in one column: one stacked rect.
		assert!(rects.contains(&IRect { x0: 32, y0: 16, x1: 48, y1: 64 }), "{rects:?}");
		assert!(!covered(&rects, 60, 5));
	}

	#[test]
	fn many_rects_are_merged_down() {
		let mut t = DirtyTiles::new(640, 480);
		// A diagonal: one distinct run per tile row.
		for i in 0..30 {
			t.add(IRect { x0: i * 16, y0: i * 16, x1: i * 16 + 1, y1: i * 16 + 1 });
		}
		let rects = t.rects();
		assert!(rects.len() <= MAX_RECTS);
		for i in 0..30 {
			assert!(covered(&rects, i * 16, i * 16));
		}
		let mut u = DirtyTiles::new(640, 480);
		u.add_all(&t);
		assert_eq!(u, t);
	}
}
