#![no_std]
#![forbid(unsafe_code)]

mod generated;

pub use generated::*;

#[cfg(test)]
mod tests {
    use crate::{INSTBITS, McOpcode};

    #[test]
    #[expect(
        clippy::as_conversions,
        reason = "the enum is repr(u16), so a discriminant casts to u16 and to usize to index"
    )]
    fn opcode_tables_pin_the_source_tsv_values() {
        assert_eq!(INSTBITS.len(), 3669);

        assert_eq!(McOpcode::PHI as u16, 0);
        assert_eq!(INSTBITS[McOpcode::PHI as usize], 0);

        let atomic = McOpcode::BUFFER_ATOMIC_ADD_BOTHEN_RTN_vi;
        assert_eq!(atomic as u16, 1356);
        assert_eq!(INSTBITS[atomic as usize], 0xe108_7000);

        let last = McOpcode::V_XOR_B32_e64_vi;
        assert_eq!(last as u16, 3668);
        assert_eq!(INSTBITS[last as usize], 0xd115_0000);
    }
}
