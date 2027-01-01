//! The shared back end: turns one Cranelift function into machine code for this computer.

use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::ir::{
    AbiParam, ExternalName, Function, Signature, UserExternalName, UserFuncName, types,
};
use cranelift_codegen::isa::{self, CallConv, OwnedTargetIsa, TargetFrontendConfig};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::{Context, RelocTarget, control::ControlPlane};

#[cfg(target_arch = "aarch64")]
const TARGET: &str = "aarch64-unknown-linux-gnu";
#[cfg(target_arch = "x86_64")]
const TARGET: &str = "x86_64-unknown-linux-gnu";

/// Something that compiled code can jump to: a region by its key, or one of the shared pieces.
pub type Target = u64;

/// A direct branch that has to be filled in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub offset: usize,
    pub target: Target,
}

pub struct Code {
    pub bytes: Vec<u8>,
    pub links: Vec<Link>,
}

pub struct Backend {
    isa: OwnedTargetIsa,
}

impl Backend {
    /// Settings are in section 5.8 of DESIGN.md.
    ///
    /// # Errors
    /// When Cranelift does not know this processor or a setting.
    pub fn new() -> Result<Self, String> {
        let mut flags = settings::builder();
        let yes_or_no = |yes| if yes { "true" } else { "false" };
        for (name, value) in [
            // Its optimizer takes as long as everything else together, and its code was no faster.
            ("opt_level", "none"),
            ("enable_pinned_reg", "true"),
            // Cranelift cannot make tail calls on x86-64 without them.
            (
                "preserve_frame_pointers",
                yes_or_no(cfg!(target_arch = "x86_64")),
            ),
            ("enable_probestack", "false"),
            ("enable_verifier", yes_or_no(cfg!(debug_assertions))),
        ] {
            flags.set(name, value).map_err(|error| error.to_string())?;
        }
        let isa = isa::lookup_by_name(TARGET)
            .map_err(|error| error.to_string())?
            .finish(settings::Flags::new(flags))
            .map_err(|error| error.to_string())?;
        Ok(Self { isa })
    }

    /// What the builder of a function has to know.
    #[must_use]
    pub fn config(&self) -> TargetFrontendConfig {
        self.isa.frontend_config()
    }

    /// Between regions: the clocks left, A, X, Y, S, and the status of `recomp::key`.
    #[must_use]
    pub fn region_signature() -> Signature {
        let mut signature = Signature::new(CallConv::Tail);
        let params = [types::I32; 5].into_iter().chain([types::I64]);
        signature.params.extend(params.map(AbiParam::new));
        signature
    }

    /// What the functions that `bridge` makes take: the address of the owner of everything, and numbers.
    #[must_use]
    pub fn bridge_signature(numbers: usize) -> Signature {
        let mut signature = Signature::new(CallConv::PreserveAll);
        let sizes = [types::I64].into_iter();
        let sizes = sizes.chain(std::iter::repeat_n(types::I32, numbers));
        signature.params.extend(sizes.map(AbiParam::new));
        signature
    }

    #[must_use]
    pub fn new_function(signature: Signature) -> Function {
        Function::with_name_signature(UserFuncName::default(), signature)
    }

    #[must_use]
    pub fn name_of(target: Target) -> UserExternalName {
        let bytes = target.to_le_bytes();
        let half = |at: usize| {
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        UserExternalName {
            namespace: half(4),
            index: half(0),
        }
    }

    /// Compiles a function. `None` if that is not possible, or if it needs more than direct branches.
    #[must_use]
    pub fn compile(&self, function: Function) -> Option<Code> {
        let mut context = Context::for_function(function);
        if let Err(error) = context.compile(&*self.isa, &mut ControlPlane::default()) {
            debug_assert!(false, "{}", error.inner);
            return None;
        }
        let buffer = &context.compiled_code()?.buffer;
        let names = context.func.params.user_named_funcs();
        let links = buffer.relocs().iter().map(|reloc| {
            let RelocTarget::ExternalName(ExternalName::User(name)) = &reloc.target else {
                return None;
            };
            let name = &names[*name];
            matches!(reloc.kind, Reloc::Arm64Call | Reloc::X86CallPCRel4).then_some(Link {
                offset: reloc.offset as usize,
                target: u64::from(name.namespace) << 32 | u64::from(name.index),
            })
        });
        Some(Code {
            links: links.collect::<Option<_>>()?,
            bytes: buffer.data().to_vec(),
        })
    }
}
