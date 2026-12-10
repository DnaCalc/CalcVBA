use calcvba_runtime::Variant;

pub(crate) const MODE_INPUT: i32 = 0;
pub(crate) const MODE_OUTPUT: i32 = 1;
pub(crate) const MODE_APPEND: i32 = 2;
pub(crate) const MODE_BINARY: i32 = 3;
pub(crate) const MODE_RANDOM: i32 = 4;

/// The FileSystemHal open mode packs the file number above the access and mode bits.
#[derive(Clone, Copy)]
pub(crate) struct FileOpenMode(i32);

impl FileOpenMode {
    pub(crate) fn from_variant(mode: &Variant) -> Option<Self> {
        mode.as_i32()
            .or_else(|| mode.as_i16().map(i32::from))
            .or_else(|| mode.as_u8().map(i32::from))
            .map(Self)
    }

    pub(crate) fn from_packed(mode: i32) -> Self {
        Self(mode)
    }

    pub(crate) fn file_number(self) -> i32 {
        self.0 >> 16
    }

    pub(crate) fn kind(self) -> i32 {
        self.0 & 0xF
    }

    pub(crate) fn access_read(self) -> bool {
        matches!(self.kind(), MODE_BINARY | MODE_RANDOM) && (self.0 >> 4) & 3 == 1
    }

    pub(crate) fn requires_write(self) -> bool {
        self.kind() != MODE_INPUT && !self.access_read()
    }

    pub(crate) fn requires_read(self) -> bool {
        self.kind() != MODE_OUTPUT
    }
}
