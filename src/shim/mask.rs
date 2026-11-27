//! Replace secret values in a stream of output while it passes through.

use zeroize::Zeroizing;

/// What a value is replaced with.
pub const CONCEALED: &[u8] = b"<concealed by sesam>";

/// Values shorter than this are left alone: masking them would shred
/// ordinary output.
pub const MIN_MASK_LEN: usize = 4;

/// Feed it output in pieces; it writes the same output with every secret
/// replaced. It only holds bytes back while they could still be the start
/// of a secret, so ordinary output passes through at once.
pub struct Masker {
    secrets: Vec<Zeroizing<Vec<u8>>>,
    held: Vec<u8>,
}

impl Masker {
    pub fn new(secrets: &[&[u8]]) -> Masker {
        let mut kept: Vec<Zeroizing<Vec<u8>>> = Vec::new();
        for secret in secrets {
            if secret.len() >= MIN_MASK_LEN && !kept.iter().any(|known| known.as_slice() == *secret) {
                kept.push(Zeroizing::new(secret.to_vec()));
            }
        }
        // Longest first, so a value that contains another is replaced whole.
        kept.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        Masker { secrets: kept, held: Vec::new() }
    }

    pub fn feed(&mut self, input: &[u8], out: &mut Vec<u8>) {
        if self.secrets.is_empty() {
            out.extend_from_slice(input);
            return;
        }
        self.held.extend_from_slice(input);
        self.pass(out, false);
    }

    /// The stream has ended: release what was still held back.
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        self.pass(out, true);
    }

    /// Write out everything that is decided. While more output may follow,
    /// a tail that could still grow into a secret stays behind.
    fn pass(&mut self, out: &mut Vec<u8>, at_end: bool) {
        let data = std::mem::take(&mut self.held);
        let mut at = 0;
        while at < data.len() {
            let rest = &data[at..];
            let may_grow = !at_end
                && self.secrets.iter().any(|secret| rest.len() < secret.len() && secret.starts_with(rest));
            if may_grow {
                break;
            }
            match self.secrets.iter().find(|secret| rest.starts_with(secret)) {
                Some(secret) => {
                    out.extend_from_slice(CONCEALED);
                    at += secret.len();
                }
                None => {
                    out.push(data[at]);
                    at += 1;
                }
            }
        }
        self.held = data[at..].to_vec();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(secrets: &[&[u8]], pieces: &[&[u8]]) -> Vec<u8> {
        let mut masker = Masker::new(secrets);
        let mut out = Vec::new();
        for piece in pieces {
            masker.feed(piece, &mut out);
        }
        masker.finish(&mut out);
        out
    }

    #[test]
    fn replaces_a_value_in_the_middle() {
        assert_eq!(
            mask(&[b"s3cretvalue"], &[b"token=s3cretvalue; done"]),
            b"token=<concealed by sesam>; done"
        );
        assert_eq!(
            mask(&[b"s3cretvalue", b"other-one"], &[b"s3cretvalueother-ones3cretvalue"]),
            [CONCEALED, CONCEALED, CONCEALED].concat()
        );
    }

    #[test]
    fn replaces_a_value_split_over_two_feeds() {
        assert_eq!(mask(&[b"s3cretvalue"], &[b"a s3cr", b"etvalue b"]), b"a <concealed by sesam> b");
        assert_eq!(
            mask(&[b"s3cretvalue"], &[b"s", b"3", b"c", b"r", b"e", b"t", b"v", b"a", b"l", b"u", b"e"]),
            CONCEALED
        );
    }

    #[test]
    fn plain_output_is_passed_on_at_once() {
        let mut m = Masker::new(&[b"s3cretvalue"]);
        let mut out = vec![];
        m.feed(b"hello\n", &mut out);
        assert_eq!(out, b"hello\n");

        // Only the part that could still become the secret is held back.
        m.feed(b"x s3cr", &mut out);
        assert_eq!(out, b"hello\nx ");
        m.feed(b"ab", &mut out);
        assert_eq!(out, b"hello\nx s3crab");
    }

    #[test]
    fn a_started_but_unfinished_match_is_released_by_finish() {
        assert_eq!(mask(&[b"s3cretvalue"], &[b"ends with s3cretval"]), b"ends with s3cretval");
    }

    #[test]
    fn short_values_are_left_alone() {
        assert_eq!(mask(&[b"abc"], &[b"abc abc"]), b"abc abc");
        assert_eq!(mask(&[b"abcd"], &[b"abcd"]), CONCEALED);
        assert_eq!(mask(&[], &[b"nothing to hide"]), b"nothing to hide");
    }

    #[test]
    fn the_longer_value_wins_when_one_contains_another() {
        assert_eq!(mask(&[b"s3cret", b"s3cretvalue"], &[b"s3cretvalue"]), CONCEALED);
        assert_eq!(mask(&[b"s3cret", b"s3cretvalue"], &[b"s3cretva"]), [CONCEALED, b"va"].concat());
    }

    #[test]
    fn values_that_are_not_text_are_replaced_too() {
        assert_eq!(mask(&[b"a\nb\n\xff"], &[b"<a\nb\n\xff>"]), b"<<concealed by sesam>>");
    }
}
