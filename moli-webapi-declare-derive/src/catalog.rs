use std::collections::{HashMap, HashSet};

use proc_macro2::TokenStream;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{Ident, LitStr, Result, Token};

struct Declaration {
    ident: Ident,
    name: LitStr,
    parent: Option<Ident>,
}

pub(super) struct Catalog(Vec<Declaration>);

impl Parse for Catalog {
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        let mut declarations = Vec::new();
        while !input.is_empty() {
            let ident: Ident = input.parse()?;
            let name = if input.parse::<Option<Token![=]>>()?.is_some() {
                input.parse()?
            } else {
                LitStr::new(&ident.to_string(), ident.span())
            };
            let parent = if input.parse::<Option<Token![:]>>()?.is_some() {
                Some(input.parse()?)
            } else {
                None
            };
            input.parse::<Token![;]>()?;
            declarations.push(Declaration {
                ident,
                name,
                parent,
            });
        }
        Ok(Self(declarations))
    }
}

impl Catalog {
    pub(super) fn expand(self) -> Result<TokenStream> {
        let declarations = self.0;
        let mut by_ident = HashMap::new();
        let mut names = HashSet::new();
        for (i, decl) in declarations.iter().enumerate() {
            if by_ident.insert(&decl.ident, i).is_some() {
                return Err(syn::Error::new_spanned(&decl.ident, "duplicate interface"));
            }
            if decl.name.value() == "Object" || !names.insert(decl.name.value()) {
                return Err(syn::Error::new_spanned(
                    &decl.name,
                    "invalid or duplicate Web IDL name",
                ));
            }
        }
        let mut children = vec![vec![]; declarations.len()];
        let mut roots = vec![];
        for (i, decl) in declarations.iter().enumerate() {
            if let Some(parent) = &decl.parent {
                let index = by_ident.get(parent).ok_or_else(|| {
                    syn::Error::new_spanned(parent, "unknown parent in Web IDL catalog")
                })?;
                children[*index].push(i);
            } else {
                roots.push(i);
            }
        }

        // Every declaration has at most one parent. A cycle cannot be
        // reached from a root, so a traversal must visit every declaration.
        fn visit(
            i: usize,
            children: &[Vec<usize>],
            order: &mut Vec<usize>,
            ranges: &mut [(usize, usize)],
        ) {
            let start = order.len();
            order.push(i);
            for &child in &children[i] {
                visit(child, children, order, ranges);
            }
            ranges[i] = (start, order.len());
        }
        let mut order = Vec::new();
        let mut ranges = vec![(0, 0); declarations.len()];
        for root in roots {
            visit(root, &children, &mut order, &mut ranges);
        }
        if let Some(i) = ranges.iter().position(|&(_, end)| end == 0) {
            return Err(syn::Error::new_spanned(
                &declarations[i].ident,
                "cyclic Web IDL inheritance",
            ));
        }
        let mut entries = Vec::new();
        let mut lookups = Vec::new();
        let mut interfaces = Vec::new();
        for i in order {
            let Declaration {
                ident,
                name,
                parent,
            } = &declarations[i];
            let (id, end) = ranges[i];
            let parent = match parent {
                Some(parent) => {
                    let index = ranges[by_ident[parent]].0;
                    quote! { ::std::option::Option::Some(#index) }
                }
                None => quote! { ::std::option::Option::None },
            };
            entries.push(quote!{ ::moli_webapi_declare::StaticInterface {name:#name, parent:#parent, end:#end} });
            lookups.push(quote! { #name => ::std::option::Option::Some(#id) });
            interfaces.push(quote!{
                #[allow(clippy::upper_case_acronyms)]
                pub struct #ident;
                #[allow(dead_code)]
                impl #ident {
                    pub const NAME: &'static str = #name;
                    pub const DESCRIPTOR: ::moli_webapi_declare::WebApiInterfaceDescriptor =
                        CATALOG.at(#id);
                    pub fn is_instance<'s>(
                        scope: &mut ::moli_webapi_declare::v8::PinScope<'s, '_>,
                        object: ::moli_webapi_declare::v8::Local<'s, ::moli_webapi_declare::v8::Object>,
                    ) -> bool {
                        Self::DESCRIPTOR.is_instance(scope, object)
                    }
                }
            });
        }
        Ok(quote! {
            pub static CATALOG: ::moli_webapi_declare::StaticInterfaceCatalog =
                ::moli_webapi_declare::StaticInterfaceCatalog::new(
                    &[#(#entries,)*],
                    |name| match name {
                        #(#lookups,)*
                        _ => ::std::option::Option::None,
                    }
                );
            #(#interfaces)*
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_interface_forests_before_emitting_ids() {
        for source in [
            "Leaf: Missing;",
            "A: B; B: A;",
            "A; A;",
            "A; Other = \"A\";",
            "Object;",
        ] {
            assert!(
                syn::parse_str::<Catalog>(source).unwrap().expand().is_err(),
                "{source}"
            );
        }
    }
}
