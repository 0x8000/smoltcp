use crate::wire::TcpSeqNumber;

const MAX_SACK_BLOCKS: usize = 32;

/// Fixed-capacity sorted, non-overlapping SACK scoreboard for one TCP sender.
///
/// All stored ranges lie within `[una, snd_nxt]` (strictly `< 2^31` bytes wide),
/// so `TcpSeqNumber`'s wrapping comparisons form a total order over stored edges.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub(super) struct SackScoreboard {
    blocks: [(TcpSeqNumber, TcpSeqNumber); MAX_SACK_BLOCKS],
    len: usize,
}

impl Default for SackScoreboard {
    fn default() -> Self {
        Self::new()
    }
}

impl SackScoreboard {
    pub(super) const fn new() -> Self {
        Self {
            blocks: [(TcpSeqNumber(0), TcpSeqNumber(0)); MAX_SACK_BLOCKS],
            len: 0,
        }
    }

    pub(super) fn clear(&mut self) {
        self.len = 0;
    }

    pub(super) fn advance_una(&mut self, una: TcpSeqNumber) {
        let mut write = 0;
        for read in 0..self.len {
            let (left, right) = self.blocks[read];
            if right <= una {
                continue;
            }
            let clamped_left = if left < una { una } else { left };
            self.blocks[write] = (clamped_left, right);
            write += 1;
        }
        self.len = write;
    }

    /// Inserts and merges `[left, right)` clamped to `[una, snd_nxt]`, returning
    /// the number of newly SACKed bytes added to the scoreboard.
    pub(super) fn record_sack(
        &mut self,
        left: TcpSeqNumber,
        right: TcpSeqNumber,
        una: TcpSeqNumber,
        snd_nxt: TcpSeqNumber,
    ) -> usize {
        if right <= left || right <= una || left >= snd_nxt {
            return 0;
        }
        let mut new_left = if left < una { una } else { left };
        let mut new_right = if right > snd_nxt { snd_nxt } else { right };
        if new_right <= new_left {
            return 0;
        }

        let before = self.sacked_bytes();

        let mut merged = [(TcpSeqNumber(0), TcpSeqNumber(0)); MAX_SACK_BLOCKS];
        let mut out = 0;
        let mut inserted = false;

        for i in 0..self.len {
            let (b_left, b_right) = self.blocks[i];
            if b_right < new_left {
                if out < MAX_SACK_BLOCKS {
                    merged[out] = (b_left, b_right);
                    out += 1;
                }
            } else if new_right < b_left {
                if !inserted && out < MAX_SACK_BLOCKS {
                    merged[out] = (new_left, new_right);
                    out += 1;
                    inserted = true;
                }
                if out < MAX_SACK_BLOCKS {
                    merged[out] = (b_left, b_right);
                    out += 1;
                }
            } else {
                if b_left < new_left {
                    new_left = b_left;
                }
                if b_right > new_right {
                    new_right = b_right;
                }
            }
        }

        if !inserted && out < MAX_SACK_BLOCKS {
            merged[out] = (new_left, new_right);
            out += 1;
        }

        self.blocks = merged;
        self.len = out;
        self.sacked_bytes().saturating_sub(before)
    }

    pub(super) fn sacked_bytes(&self) -> usize {
        let mut total = 0usize;
        for i in 0..self.len {
            let (left, right) = self.blocks[i];
            if right > left {
                total = total.saturating_add(right - left);
            }
        }
        total
    }

    /// Returns `(sacked_bytes_above, sacked_blocks_above)` strictly above `seq`.
    pub(super) fn sacked_above(&self, seq: TcpSeqNumber) -> (usize, usize) {
        let mut bytes = 0usize;
        let mut blocks = 0usize;
        for i in 0..self.len {
            let (left, right) = self.blocks[i];
            if right <= seq {
                continue;
            }
            let eff_left = if left < seq { seq } else { left };
            if right > eff_left {
                bytes = bytes.saturating_add(right - eff_left);
                blocks += 1;
            }
        }
        (bytes, blocks)
    }

    /// Finds the first unsacked hole `[start, end)` within `[max(una, start_from), end_seq)`.
    pub(super) fn first_hole(
        &self,
        una: TcpSeqNumber,
        end_seq: TcpSeqNumber,
        start_from: TcpSeqNumber,
    ) -> Option<(TcpSeqNumber, TcpSeqNumber)> {
        let mut cursor = if start_from > una { start_from } else { una };
        if cursor >= end_seq {
            return None;
        }
        for i in 0..self.len {
            let (b_left, b_right) = self.blocks[i];
            if b_right <= cursor {
                continue;
            }
            if b_left > cursor {
                let hole_end = if b_left < end_seq { b_left } else { end_seq };
                if hole_end > cursor {
                    return Some((cursor, hole_end));
                }
                return None;
            }
            if b_right > cursor {
                cursor = b_right;
                if cursor >= end_seq {
                    return None;
                }
            }
        }
        if cursor < end_seq {
            Some((cursor, end_seq))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoreboard_merges_overlaps_and_finds_holes() {
        let mut sb = SackScoreboard::new();
        let una = TcpSeqNumber(1000);
        let snd_nxt = TcpSeqNumber(10000);

        assert_eq!(
            sb.record_sack(TcpSeqNumber(2000), TcpSeqNumber(3000), una, snd_nxt),
            1000
        );
        assert_eq!(
            sb.record_sack(TcpSeqNumber(4000), TcpSeqNumber(5000), una, snd_nxt),
            1000
        );
        assert_eq!(
            sb.record_sack(TcpSeqNumber(2500), TcpSeqNumber(4000), una, snd_nxt),
            1000
        );
        assert_eq!(sb.sacked_bytes(), 3000);
        assert_eq!(
            sb.first_hole(una, snd_nxt, una),
            Some((TcpSeqNumber(1000), TcpSeqNumber(2000)))
        );
        assert_eq!(
            sb.first_hole(una, snd_nxt, TcpSeqNumber(2000)),
            Some((TcpSeqNumber(5000), TcpSeqNumber(10000)))
        );

        sb.advance_una(TcpSeqNumber(2500));
        assert_eq!(sb.sacked_bytes(), 2500);
        assert_eq!(
            sb.first_hole(TcpSeqNumber(2500), snd_nxt, TcpSeqNumber(2500)),
            Some((TcpSeqNumber(5000), TcpSeqNumber(10000)))
        );
    }

    #[test]
    fn scoreboard_handles_sequence_wraparound() {
        let mut sb = SackScoreboard::new();
        let una = TcpSeqNumber(i32::MAX - 500);
        let snd_nxt = una + 5000;
        let b_left = una + 1000;
        let b_right = una + 3000;

        assert_eq!(sb.record_sack(b_left, b_right, una, snd_nxt), 2000);
        assert_eq!(sb.sacked_above(una), (2000, 1));
        assert_eq!(sb.first_hole(una, snd_nxt, una), Some((una, b_left)));
        assert_eq!(
            sb.first_hole(una, snd_nxt, b_left),
            Some((b_right, snd_nxt))
        );
    }
}
