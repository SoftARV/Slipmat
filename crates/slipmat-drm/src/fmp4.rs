// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Turning an encrypted fragmented MP4 into a plain one, in place.
//!
//! Two things have to happen, and either alone leaves the file unplayable:
//!
//! - **Every sample is decrypted on its own.** cbcs restarts the cipher at each
//!   sample, so the sample table in each `moof`'s `trun` decides where one ends
//!   and the next begins. Decrypting a whole `mdat` as one run corrupts every
//!   sample after the first.
//! - **The sample entry stops saying it is encrypted.** `enca` + `sinf` makes
//!   qtdemux announce `application/x-cenc`, which no decoder accepts — GStreamer
//!   reports that as a missing plug-in. The entry takes back the codec named in
//!   `frma`, and the protection boxes are renamed `free` so no size changes.
//!
//! Nothing is ever resized, so no offset anywhere in the file has to move.

use std::ops::Range;

use anyhow::{Result, anyhow};

/// Decrypts a file as it arrives. Each top-level box is held until it is
/// whole, then handed back plain — so the first fragment can be playing while
/// the rest is still downloading.
#[derive(Default)]
pub struct Decryptor {
    buf: Vec<u8>,
    /// File offset of `buf[0]`; sample ranges are in file offsets.
    at: usize,
    pending: Vec<Range<usize>>,
    /// How many `moof`s have been seen, counting the one whose samples are pending.
    fragments: usize,
}

/// Where a sample sits, which is what decides the key it was encrypted with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    /// Its offset in the file.
    pub file_at: usize,
    /// The fragment it belongs to, from 0.
    pub fragment: usize,
}

impl Decryptor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Take the next piece of the file, and return whatever is now plain.
    pub fn push(
        &mut self,
        chunk: &[u8],
        mut decrypt: impl FnMut(Sample, &mut [u8]) -> Result<()>,
    ) -> Result<Vec<u8>> {
        self.buf.extend_from_slice(chunk);
        let mut done = 0;
        while let Some((size, header, kind)) = box_header(&self.buf[done..])? {
            if done + size > self.buf.len() {
                break;
            }
            let file_at = self.at + done;
            let bytes = &mut self.buf[done..done + size];
            match &kind {
                b"moov" => clear_protection(bytes, header, size)?,
                b"moof" => {
                    self.pending = sample_ranges(bytes, 0, size, file_at)?;
                    self.fragments += 1;
                    forget_sample_encryption(bytes, 0, size);
                }
                b"mdat" => {
                    let payload = file_at + header..file_at + size;
                    let samples = std::mem::take(&mut self.pending);
                    if samples.is_empty() {
                        return Err(anyhow!("mdat at {file_at} has no moof describing it"));
                    }
                    let fragment = self.fragments.saturating_sub(1);
                    for range in samples {
                        if range.start < payload.start || range.end > payload.end {
                            return Err(anyhow!("sample {range:?} lies outside mdat {payload:?}"));
                        }
                        let sample = Sample {
                            file_at: range.start,
                            fragment,
                        };
                        decrypt(
                            sample,
                            &mut bytes[range.start - file_at..range.end - file_at],
                        )?;
                    }
                }
                _ => {}
            }
            done += size;
        }
        self.at += done;
        Ok(self.buf.drain(..done).collect())
    }

    /// The file has ended: anything still held is a box that never completed.
    pub fn finish(&self) -> Result<()> {
        if self.buf.is_empty() {
            Ok(())
        } else {
            Err(anyhow!(
                "file ended inside a box, {} bytes short of whole",
                self.buf.len()
            ))
        }
    }
}

/// `(size, header length, type)` of the box at the start of `data`, or `None`
/// while too little of it has arrived to say.
fn box_header(data: &[u8]) -> Result<Option<(usize, usize, [u8; 4])>> {
    if data.len() < 8 {
        return Ok(None);
    }
    let kind = bytes(data, 4);
    let (size, header) = match be32(data, 0) {
        // "To the end of the file" cannot be honoured before the end arrives.
        0 => return Err(anyhow!("box runs to end of file; cannot stream it")),
        1 if data.len() < 16 => return Ok(None),
        1 => (be64(data, 8) as usize, 16),
        n => (n as usize, 8),
    };
    if size < header {
        return Err(anyhow!("malformed box header: size {size}"));
    }
    Ok(Some((size, header, kind)))
}

/// `(start, end, type)` of each box in `data[from..to]`. Stops at the first
/// malformed header rather than guessing past it.
fn boxes(data: &[u8], from: usize, to: usize) -> Vec<(usize, usize, [u8; 4])> {
    let mut out = Vec::new();
    let mut at = from;
    while at + 8 <= to {
        let size = be32(data, at) as usize;
        let size = match size {
            0 => to - at,
            1 if at + 16 <= to => be64(data, at + 8) as usize,
            _ => size,
        };
        if size < 8 || at + size > to {
            break;
        }
        let kind = [data[at + 4], data[at + 5], data[at + 6], data[at + 7]];
        out.push((at, at + size, kind));
        at += size;
    }
    out
}

fn child(data: &[u8], from: usize, to: usize, kind: &[u8; 4]) -> Option<(usize, usize)> {
    boxes(data, from, to)
        .into_iter()
        .find(|(_, _, k)| k == kind)
        .map(|(s, e, _)| (s, e))
}

/// Rewrite every protected sample entry under `moov` back to its own codec.
fn clear_protection(data: &mut [u8], from: usize, to: usize) -> Result<()> {
    for (trak, trak_end, kind) in boxes(data, from, to) {
        if &kind != b"trak" {
            continue;
        }
        let stsd = [b"mdia", b"minf", b"stbl", b"stsd"]
            .iter()
            .try_fold((trak + 8, trak_end), |(s, e), k| {
                child(data, s, e, k).map(|(cs, ce)| (cs + 8, ce))
            });
        let Some((stsd, stsd_end)) = stsd else {
            continue;
        };
        // stsd is a full box: version/flags, then the entry count.
        for (entry, entry_end, kind) in boxes(data, stsd + 8, stsd_end) {
            if &kind == b"enca" || &kind == b"encv" {
                restore_entry(data, entry, entry_end, &kind)?;
            }
        }
    }
    Ok(())
}

fn restore_entry(data: &mut [u8], entry: usize, end: usize, kind: &[u8; 4]) -> Result<()> {
    let children = entry + 8 + entry_fields_len(data, entry, kind);
    let (sinf, sinf_end) = child(data, children, end, b"sinf")
        .ok_or_else(|| anyhow!("encrypted entry without sinf"))?;
    let (frma, _) =
        child(data, sinf + 8, sinf_end, b"frma").ok_or_else(|| anyhow!("sinf without frma"))?;
    let original: [u8; 4] = bytes(data, frma + 8);

    data[entry + 4..entry + 8].copy_from_slice(&original);
    data[sinf + 4..sinf + 8].copy_from_slice(b"free");
    tracing::debug!(
        from = %String::from_utf8_lossy(kind),
        to = %String::from_utf8_lossy(&original),
        "sample entry unprotected"
    );
    Ok(())
}

/// Bytes of fixed fields before a sample entry's child boxes.
fn entry_fields_len(data: &[u8], entry: usize, kind: &[u8; 4]) -> usize {
    if kind == b"encv" {
        return 78;
    }
    // AudioSampleEntry: 28 bytes, plus QuickTime's extensions by sound version.
    match be16(data, entry + 16) {
        1 => 28 + 16,
        2 => 28 + 36,
        _ => 28,
    }
}

/// The byte range of every sample this `moof` describes, in file order.
fn sample_ranges(
    data: &[u8],
    moof: usize,
    moof_end: usize,
    moof_file_at: usize,
) -> Result<Vec<Range<usize>>> {
    let mut out = Vec::new();
    for (traf, traf_end, kind) in boxes(data, moof + 8, moof_end) {
        if &kind != b"traf" {
            continue;
        }
        let (tfhd, _) =
            child(data, traf + 8, traf_end, b"tfhd").ok_or_else(|| anyhow!("traf without tfhd"))?;
        let header = TrackFragmentHeader::parse(data, tfhd, moof_file_at);
        let mut next = None;
        for (trun, trun_end, k) in boxes(data, traf + 8, traf_end) {
            if &k == b"trun" {
                next = Some(read_trun(data, trun, trun_end, &header, next, &mut out)?);
            }
        }
    }
    Ok(out)
}

/// `senc` and its index boxes describe ciphertext that is about to be gone.
fn forget_sample_encryption(data: &mut [u8], moof: usize, moof_end: usize) {
    for (traf, traf_end, kind) in boxes(data, moof + 8, moof_end) {
        if &kind != b"traf" {
            continue;
        }
        for (s, _, k) in boxes(data, traf + 8, traf_end) {
            if matches!(&k, b"senc" | b"saiz" | b"saio") {
                data[s + 4..s + 8].copy_from_slice(b"free");
            }
        }
    }
}

struct TrackFragmentHeader {
    base: usize,
    default_size: Option<u32>,
}

impl TrackFragmentHeader {
    fn parse(data: &[u8], tfhd: usize, moof_file_at: usize) -> Self {
        let flags = be32(data, tfhd + 8) & 0x00ff_ffff;
        let mut at = tfhd + 16; // header, version/flags, track_ID
        let mut base = moof_file_at;
        if flags & 0x01 != 0 {
            base = be64(data, at) as usize;
            at += 8;
        }
        for bit in [0x02, 0x08] {
            if flags & bit != 0 {
                at += 4;
            }
        }
        let default_size = (flags & 0x10 != 0).then(|| be32(data, at));
        Self { base, default_size }
    }
}

/// Append this run's samples; returns where the next run continues from.
fn read_trun(
    data: &[u8],
    trun: usize,
    end: usize,
    header: &TrackFragmentHeader,
    continue_from: Option<usize>,
    out: &mut Vec<Range<usize>>,
) -> Result<usize> {
    let flags = be32(data, trun + 8) & 0x00ff_ffff;
    let count = be32(data, trun + 12) as usize;
    let mut at = trun + 16;

    let mut pos = continue_from.unwrap_or(header.base);
    if flags & 0x01 != 0 {
        let offset = be32(data, at) as i32;
        pos = header
            .base
            .checked_add_signed(offset as isize)
            .ok_or_else(|| anyhow!("trun data offset underflows"))?;
        at += 4;
    }
    if flags & 0x04 != 0 {
        at += 4;
    }

    let per_sample = [0x100, 0x200, 0x400, 0x800]
        .iter()
        .filter(|&&bit| flags & bit != 0)
        .count()
        * 4;
    for _ in 0..count {
        if at + per_sample > end {
            return Err(anyhow!("trun sample table runs past its box"));
        }
        let size = if flags & 0x200 != 0 {
            be32(data, at + if flags & 0x100 != 0 { 4 } else { 0 })
        } else {
            header
                .default_size
                .ok_or_else(|| anyhow!("sample has no size in trun or tfhd"))?
        } as usize;
        out.push(pos..pos + size);
        pos += size;
        at += per_sample;
    }
    Ok(pos)
}

// Out-of-range reads give zero, which every caller treats as malformed.
fn bytes<const N: usize>(d: &[u8], at: usize) -> [u8; N] {
    d.get(at..at + N)
        .and_then(|b| b.try_into().ok())
        .unwrap_or([0; N])
}

fn be16(d: &[u8], at: usize) -> u16 {
    u16::from_be_bytes(bytes(d, at))
}

fn be32(d: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes(d, at))
}

fn be64(d: &[u8], at: usize) -> u64 {
    u64::from_be_bytes(bytes(d, at))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole file in one push, as the in-place decryptor used to take it.
    fn decrypt_in_place(
        data: &mut Vec<u8>,
        decrypt: impl FnMut(Sample, &mut [u8]) -> Result<()>,
    ) -> Result<()> {
        let mut d = Decryptor::new();
        *data = d.push(data, decrypt)?;
        d.finish()
    }

    fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(body);
        v
    }

    fn moov() -> Vec<u8> {
        let frma = bx(b"frma", b"alac");
        let sinf = bx(b"sinf", &frma);
        let mut enca = vec![0u8; 28];
        enca.extend(sinf);
        let enca = bx(b"enca", &enca);
        let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend(enca);
        let stbl = bx(b"stbl", &bx(b"stsd", &stsd));
        let trak = bx(b"trak", &bx(b"mdia", &bx(b"minf", &stbl)));
        bx(b"moov", &trak)
    }

    /// moof with two samples of 5 and 3 bytes, data offset pointing into mdat.
    fn fragment(moof_len_hint: usize) -> Vec<u8> {
        let tfhd = bx(b"tfhd", &[0, 0x02, 0, 0, 0, 0, 0, 1]); // default-base-is-moof
        let mut trun = vec![0, 0, 0x02, 0x01, 0, 0, 0, 2];
        trun.extend((moof_len_hint as u32 + 8).to_be_bytes());
        trun.extend(5u32.to_be_bytes());
        trun.extend(3u32.to_be_bytes());
        let traf = bx(
            b"traf",
            &[tfhd, bx(b"trun", &trun), bx(b"senc", &[0; 8])].concat(),
        );
        bx(b"moof", &traf)
    }

    fn file() -> Vec<u8> {
        let len = fragment(0).len();
        let mut f = moov();
        f.extend(fragment(len));
        f.extend(bx(b"mdat", b"AAAAABBB"));
        f
    }

    #[test]
    fn each_sample_is_decrypted_separately() {
        let mut data = file();
        let mut seen = Vec::new();
        decrypt_in_place(&mut data, |_, s| {
            seen.push(s.to_vec());
            s.fill(b'x');
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, [b"AAAAA".to_vec(), b"BBB".to_vec()]);
        assert!(data.ends_with(b"mdatxxxxxxxx"));
    }

    #[test]
    fn samples_know_their_fragment_and_place() {
        let mut data = file();
        let second = {
            let len = fragment(0).len();
            let mut f = fragment(len);
            f.extend(bx(b"mdat", b"CCCCCDDD"));
            f
        };
        let first_mdat = data.len() - 8;
        data.extend(&second);
        let mut seen = Vec::new();
        decrypt_in_place(&mut data, |at, _| {
            seen.push(at);
            Ok(())
        })
        .unwrap();
        let at = |file_at, fragment| Sample { file_at, fragment };
        let second_mdat = data.len() - 8;
        assert_eq!(
            seen,
            [
                at(first_mdat, 0),
                at(first_mdat + 5, 0),
                at(second_mdat, 1),
                at(second_mdat + 5, 1),
            ]
        );
    }

    #[test]
    fn protection_boxes_are_gone_and_size_is_unchanged() {
        let mut data = file();
        let before = data.len();
        decrypt_in_place(&mut data, |_, _| Ok(())).unwrap();
        let has = |k: &[u8]| data.windows(4).any(|w| w == k);
        assert!(has(b"alac"));
        for k in [b"enca", b"sinf", b"senc"] {
            assert!(!has(k), "{} still present", String::from_utf8_lossy(k));
        }
        assert_eq!(data.len(), before);
    }

    #[test]
    fn byte_at_a_time_gives_the_same_file() {
        let mut whole = file();
        decrypt_in_place(&mut whole, |_, s| {
            s.reverse();
            Ok(())
        })
        .unwrap();

        let mut d = Decryptor::new();
        let mut out = Vec::new();
        for byte in file() {
            out.extend(
                d.push(&[byte], |_, s| {
                    s.reverse();
                    Ok(())
                })
                .unwrap(),
            );
        }
        d.finish().unwrap();
        assert_eq!(out, whole);
    }

    #[test]
    fn a_file_cut_short_is_an_error() {
        let mut d = Decryptor::new();
        let mut data = file();
        data.pop();
        d.push(&data, |_, _| Ok(())).unwrap();
        assert!(d.finish().is_err());
    }

    #[test]
    fn a_sample_outside_its_mdat_is_an_error() {
        let mut data = file();
        let n = data.len();
        data.truncate(n - 2);
        let mdat = data.len() - 6 - 8;
        data[mdat..mdat + 4].copy_from_slice(&14u32.to_be_bytes());
        assert!(decrypt_in_place(&mut data, |_, _| Ok(())).is_err());
    }
}
