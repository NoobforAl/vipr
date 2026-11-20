//! `tr!` and `trn!`: the app's interface text, translated at run time (see `app/src/ui/i18n.rs`).
//!
//! The English text is the key, so `tr!` replaces a literal or a `format!` without other changes:
//!
//! - `tr!("Add files")` is a `&'static str`, in the chosen language.
//! - `tr!("Key saved: {masked}")`, `tr!("{0} of {1}", a, b)` or `tr!("{name}", name = x)` is a `String`, like
//!   `format!`. Placeholders keep their names in every language, so a translation may put them in any order, and
//!   format specs work as in `format!` (`{cost:.2}`). A bare `{}` is refused: give it an index or a name.
//! - `trn!(count, "{n} recording", "{n} recordings")` picks the plural form the language needs for `count` (`{n}`
//!   is the count; more placeholders work as in `tr!`).

use proc_macro::TokenStream;
use proc_macro2::Span;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{Expr, LitStr, Token};

/// A placeholder's text between the braces, split into what it names and its format spec.
struct Hole {
    inner: String,
    name: String,
    spec: String,
}

fn holes(template: &str, span: Span) -> syn::Result<Vec<Hole>> {
    let mut out: Vec<Hole> = Vec::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
            }
            '{' => {
                let inner: String = chars.by_ref().take_while(|&c| c != '}').collect();
                let (name, spec) = match inner.split_once(':') {
                    Some((n, s)) => (n.trim().to_string(), format!(":{s}")),
                    None => (inner.trim().to_string(), String::new()),
                };
                if name.is_empty() {
                    return Err(syn::Error::new(
                        span,
                        "tr!: a bare {} can't be moved around by a translation; write {0} or {name}",
                    ));
                }
                if !out.iter().any(|h| h.inner == inner) {
                    out.push(Hole { inner, name, spec });
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

struct Args {
    template: LitStr,
    positional: Vec<Expr>,
    named: Vec<(String, Expr)>,
}

fn parse_rest(input: ParseStream, template: LitStr) -> syn::Result<Args> {
    let mut positional = Vec::new();
    let mut named = Vec::new();
    if input.parse::<Option<Token![,]>>()?.is_some() {
        let rest: Punctuated<Expr, Token![,]> = Punctuated::parse_terminated(input)?;
        for e in rest {
            match e {
                Expr::Assign(a) => match &*a.left {
                    Expr::Path(p) if p.path.get_ident().is_some() => {
                        named.push((p.path.get_ident().unwrap().to_string(), *a.right));
                    }
                    _ => return Err(syn::Error::new_spanned(a, "tr!: expected `name = value`")),
                },
                other => positional.push(other),
            }
        }
    }
    Ok(Args {
        template,
        positional,
        named,
    })
}

impl Parse for Args {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let template: LitStr = input.parse()?;
        parse_rest(input, template)
    }
}

/// `(key, formatted value)` for every placeholder, from the arguments or captured from the scope like `format!`.
fn values(args: &Args, holes: &[Hole]) -> syn::Result<Vec<proc_macro2::TokenStream>> {
    holes
        .iter()
        .map(|h| {
            let expr = if let Ok(i) = h.name.parse::<usize>() {
                let e = args.positional.get(i).ok_or_else(|| {
                    syn::Error::new(args.template.span(), format!("tr!: no argument {i}"))
                })?;
                quote!(#e)
            } else if let Some((_, e)) = args.named.iter().find(|(n, _)| *n == h.name) {
                quote!(#e)
            } else {
                let ident = syn::Ident::new(&h.name, args.template.span());
                quote!(#ident)
            };
            let key = &h.inner;
            let fmt = format!("{{{}}}", h.spec);
            Ok(quote!((#key, ::std::format!(#fmt, #expr))))
        })
        .collect()
}

#[proc_macro]
pub fn tr(input: TokenStream) -> TokenStream {
    let args = syn::parse_macro_input!(input as Args);
    let lit = &args.template;
    let found = match holes(&lit.value(), lit.span()) {
        Ok(h) => h,
        Err(e) => return e.to_compile_error().into(),
    };
    if found.is_empty() && args.positional.is_empty() && args.named.is_empty() {
        return quote!(crate::i18n::lookup(#lit)).into();
    }
    match values(&args, &found) {
        Ok(vals) => quote!(crate::i18n::fill(crate::i18n::lookup(#lit), &[#(#vals),*])).into(),
        Err(e) => e.to_compile_error().into(),
    }
}

struct PluralArgs {
    count: Expr,
    other: LitStr,
    rest: Args,
}

impl Parse for PluralArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let count: Expr = input.parse()?;
        input.parse::<Token![,]>()?;
        let one: LitStr = input.parse()?;
        input.parse::<Token![,]>()?;
        let other: LitStr = input.parse()?;
        let rest = parse_rest(input, one)?;
        Ok(PluralArgs { count, other, rest })
    }
}

#[proc_macro]
pub fn trn(input: TokenStream) -> TokenStream {
    let PluralArgs { count, other, rest } = syn::parse_macro_input!(input as PluralArgs);
    let one = &rest.template;
    let mut found = match holes(&one.value(), one.span()).and_then(|mut h| {
        for o in holes(&other.value(), other.span())? {
            if !h.iter().any(|x| x.inner == o.inner) {
                h.push(o);
            }
        }
        Ok(h)
    }) {
        Ok(h) => h,
        Err(e) => return e.to_compile_error().into(),
    };
    // `{n}` is the count itself
    found.retain(|h| h.inner != "n");
    let vals = match values(&rest, &found) {
        Ok(v) => v,
        Err(e) => return e.to_compile_error().into(),
    };
    quote!({
        let __count = #count;
        crate::i18n::fill(
            crate::i18n::plural(__count as u64, #one, #other),
            &[("n", ::std::format!("{}", __count)), #(#vals),*],
        )
    })
    .into()
}
