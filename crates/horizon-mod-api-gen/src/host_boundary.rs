//! Host method boundary-value classification and argument conversion codegen.
use syn::visit::Visit;
use syn::{FnArg, Pat, Type};

/// API records whose game representation is owned by another crate. Conversions are
/// implemented once by the game; this rule only selects the boundary, never its behaviour.
pub(super) fn text_value(ty: &Type) -> bool {
    contains_value(ty, &["Text", "GuiDraw"])
}

pub(super) fn boundary_value(ty: &Type) -> bool {
    contains_value(
        ty,
        &[
            "ItemStack",
            "BlockState",
            "GameRuleValue",
            "ItemResource",
            "ItemCost",
            "MerchantOffer",
            "Ingredient",
            "Recipe",
            "RecipeRule",
            "RecipeTemplate",
            "RecipeTrimPattern",
            "FireworkShapeIngredient",
            "AnvilResult",
            "AnvilCraft",
            "AnvilUpdate",
            "GrindstonePlace",
            "GrindstoneTake",
            "ParticleOptions",
        ],
    )
}

pub(super) fn contains_value(ty: &Type, names: &[&str]) -> bool {
    struct Values<'a>(bool, &'a [&'a str]);
    impl<'ast> Visit<'ast> for Values<'_> {
        fn visit_type_path(&mut self, path: &'ast syn::TypePath) {
            self.0 |= path
                .path
                .segments
                .last()
                .is_some_and(|segment| self.1.contains(&segment.ident.to_string().as_str()));
            syn::visit::visit_type_path(self, path);
        }
    }
    let mut values = Values(false, names);
    values.visit_type(ty);
    values.0
}

pub(super) fn result_error(output: &syn::ReturnType) -> Option<&Type> {
    let syn::ReturnType::Type(_, ty) = output else {
        return None;
    };
    let Type::Path(path) = &**ty else { return None };
    let segment = path.path.segments.last()?;
    if segment.ident != "Result" {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &segment.arguments else {
        return None;
    };
    let syn::GenericArgument::Type(error) = args.args.last()? else {
        return None;
    };
    Some(error)
}

/// A borrowed `&ItemStack`: outside a checked write, the method only reads it.
fn read_only_stack(ty: &Type) -> bool {
    matches!(ty, Type::Reference(reference) if outer_type(&reference.elem, "ItemStack"))
}

/// An optional borrowed `Option<&ItemStack>`: outside a checked write, the method only reads it.
fn option_read_only_stack(ty: &Type) -> bool {
    let Type::Path(path) = ty else { return false };
    let Some(segment) = path.path.segments.last() else {
        return false;
    };
    if segment.ident != "Option" {
        return false;
    }
    let syn::PathArguments::AngleBracketed(args) = &segment.arguments else {
        return false;
    };
    args.args
        .iter()
        .any(|arg| matches!(arg, syn::GenericArgument::Type(inner) if read_only_stack(inner)))
}

pub(super) fn outer_type(ty: &Type, expected: &str) -> bool {
    matches!(ty, Type::Path(path) if path.path.segments.last().is_some_and(|segment| segment.ident == expected))
}

/// The conversion code for a host method's boundary arguments, the arguments to pass on, and
/// whether it is a checked write (`&mut self`, a `Result`, a converted value). A checked write
/// refuses an invalid value with its error; a read converts a borrowed stack without the write
/// limits, and any other refused value makes the method return its default. With `raw_text`
/// (`#[raw_text]`) a `Text` argument reaches the game's method as the mod's own value instead of
/// the engine's, for a method that must read what the engine form drops (typed payload tags).
pub(super) fn boundary_arguments(
    sig: &syn::Signature,
    method: &str,
    raw_text: bool,
) -> Result<(String, String, bool), String> {
    let mutable = sig
        .receiver()
        .is_some_and(|receiver| receiver.mutability.is_some());
    let typed = sig
        .inputs
        .iter()
        .filter_map(|arg| match arg {
            FnArg::Typed(arg) => Some(arg),
            _ => None,
        })
        .collect::<Vec<_>>();
    let checked_write = mutable
        && result_error(&sig.output).is_some()
        && typed
            .iter()
            .any(|arg| boundary_value(&arg.ty) && !contains_value(&arg.ty, &["ParticleOptions"]));
    let mut setup = String::new();
    let mut args = Vec::new();
    for arg in typed {
        let Pat::Ident(pat) = &*arg.pat else {
            return Err(format!("{method}: unsupported argument"));
        };
        let name = pat.ident.to_string();
        let text = text_value(&arg.ty) && !raw_text;
        if !boundary_value(&arg.ty) && !text {
            args.push(name);
            continue;
        }
        let conversion = if text {
            format!("{name}.try_into_engine(&())")
        } else if !checked_write && read_only_stack(&arg.ty) {
            // Only a write imposes resident maxima: a stack vanilla stores (damage above its
            // maximum, say) still answers a read.
            format!("crate::game::api_values::stack_value({name})")
        } else if method == "item_to_json" && option_read_only_stack(&arg.ty) {
            format!("{name}.map(crate::game::api_values::stack_value).transpose()")
        } else {
            format!("{name}.try_into_engine(self.items())")
        };
        let value = if contains_value(&arg.ty, &["ParticleOptions"]) {
            format!(
                "match {name}.try_into_engine(self.items()) {{ Ok(value) => value, Err(_) => return Default::default() }}"
            )
        } else if text
            || checked_write
            || result_error(&sig.output).is_some_and(|e| outer_type(e, "ItemJsonError"))
        {
            format!("{conversion}?")
        } else if result_error(&sig.output).is_some() {
            format!(
                "match {conversion} {{ Ok(value) => value, Err(_) => return Err(mod_api::NoBackend::no_backend()) }}"
            )
        } else {
            format!(
                "match {conversion} {{ Ok(value) => value, Err(_) => return Default::default() }}"
            )
        };
        setup.push_str(&format!("let {name} = {value};\n"));
        args.push(match &*arg.ty {
            Type::Reference(_) => format!("&{name}"),
            Type::Path(path) if outer_type(&arg.ty, "Option") => {
                let segment = path.path.segments.last().unwrap();
                let borrowed = matches!(&segment.arguments, syn::PathArguments::AngleBracketed(args)
                    if args.args.iter().any(|arg| matches!(arg, syn::GenericArgument::Type(Type::Reference(_)))));
                if borrowed {
                    format!("{name}.as_ref()")
                } else {
                    name
                }
            }
            _ => name,
        });
    }
    Ok((setup, args.join(", "), checked_write))
}
