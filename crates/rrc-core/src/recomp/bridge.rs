//! Ways from compiled code to Rust that leave all registers as they are.
//!
//! An ordinary call may change half of the registers. A region that has one somewhere would keep its values in the others,
//! and save those each time it runs, even if it never gets to the call.

/// Makes a function with this name that calls another one. Its parameters are those of the other one, and the answer goes to
/// a place so many bytes from the base register. For compiled code it has the calling convention `PreserveAll`. That code
/// uses no vector registers, so those are not kept.
macro_rules! bridge {
    ($name:ident, $function:path, $answer:expr) => {
        /// # Safety
        /// As for the function that it calls. The base register is set.
        #[unsafe(naked)]
        pub unsafe extern "C" fn $name() {
            #[cfg(target_arch = "aarch64")]
            std::arch::naked_asm!(
                "stp x29, x30, [sp, #-144]!",
                "mov x29, sp",
                "stp x0, x1, [sp, #16]",
                "stp x2, x3, [sp, #32]",
                "stp x4, x5, [sp, #48]",
                "stp x6, x7, [sp, #64]",
                "stp x8, x9, [sp, #80]",
                "stp x10, x11, [sp, #96]",
                "stp x12, x13, [sp, #112]",
                "stp x14, x15, [sp, #128]",
                "bl {function}",
                "str w0, [x21, #{answer}]",
                "ldp x0, x1, [sp, #16]",
                "ldp x2, x3, [sp, #32]",
                "ldp x4, x5, [sp, #48]",
                "ldp x6, x7, [sp, #64]",
                "ldp x8, x9, [sp, #80]",
                "ldp x10, x11, [sp, #96]",
                "ldp x12, x13, [sp, #112]",
                "ldp x14, x15, [sp, #128]",
                "ldp x29, x30, [sp], #144",
                "ret",
                function = sym $function,
                answer = const $answer,
            );
            #[cfg(target_arch = "x86_64")]
            std::arch::naked_asm!(
                "push rax",
                "push rcx",
                "push rdx",
                "push rsi",
                "push rdi",
                "push r8",
                "push r9",
                "push r10",
                "push r11",
                "call {function}",
                "mov dword ptr [r15 + {answer}], eax",
                "pop r11",
                "pop r10",
                "pop r9",
                "pop r8",
                "pop rdi",
                "pop rsi",
                "pop rdx",
                "pop rcx",
                "pop rax",
                "ret",
                function = sym $function,
                answer = const $answer,
            );
        }
    };
}
pub(crate) use bridge;
