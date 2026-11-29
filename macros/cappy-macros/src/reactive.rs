use proc_macro2::TokenStream;
use quote::quote;
use syn::punctuated::Punctuated;
use syn::{
    Attribute, Data, DeriveInput, Field, Fields, Generics, Ident, Token, parse_quote,
    spanned::Spanned,
};

pub fn expand(input: &DeriveInput) -> syn::Result<TokenStream> {
    if let Some(attr) = input
        .attrs
        .iter()
        .find(|attr| attr.path().is_ident("component"))
    {
        return Err(syn::Error::new(
            attr.path().span(),
            "#[component] already tracks its fields; remove #[store]",
        ));
    }
    let fields = named_fields(input, "#[store]")?;
    let vis = &input.vis;
    let name = &input.ident;
    let attrs = without_clone_copy_derives(&input.attrs)?;
    let mut generics = with_into_reactive(&input.generics);
    let copy_types: Vec<TokenStream> = fields
        .iter()
        .map(|field| {
            let ty = &field.ty;
            quote!(<#ty as ::cappy::IntoReactive>::Output)
        })
        .collect();
    {
        let predicates = &mut generics.make_where_clause().predicates;
        for ty in &copy_types {
            predicates.push(syn::parse_quote!(#ty: ::core::marker::Copy));
        }
    }
    let (impl_generics, type_generics, where_clause) = generics.split_for_impl();
    let reactive_fields = fields.iter().copied().map(reactive_field);
    let field_args = fields.iter().map(|field| {
        let field_name = field.ident.as_ref().expect("named field");
        let ty = &field.ty;
        quote!(#field_name: #ty)
    });
    let field_inits = fields.iter().map(|field| {
        let field_name = field.ident.as_ref().expect("named field");
        quote!(#field_name: ::cappy::IntoReactive::into_reactive(#field_name))
    });
    let tracked = tracked_impls(name, &generics, &copy_types);
    let marker = singleton_marker(vis, name, &generics);
    let singleton = singleton_impl(name, &generics, &fields);

    Ok(quote! {
        #[derive(Clone, Copy)]
        #(#attrs)*
        #vis struct #name #impl_generics #where_clause {
            #(#reactive_fields)*
        }

        impl #impl_generics #name #type_generics #where_clause {
            pub fn new(#(#field_args),*) -> Self {
                Self {
                    #(#field_inits,)*
                }
            }

        }

        #marker

        #singleton

        #tracked
    })
}

/// Same name as the struct, in the value namespace, so `cx.use_store(Name)` can name it.
fn singleton_marker(vis: &syn::Visibility, name: &Ident, generics: &Generics) -> TokenStream {
    if generics.params.is_empty() {
        quote! {
            #[allow(non_upper_case_globals, dead_code)]
            #vis const #name: ::cappy::SingletonOf<#name> = ::cappy::SingletonOf::new();
        }
    } else {
        let (impl_generics, type_generics, where_clause) = generics.split_for_impl();
        quote! {
            #[allow(non_snake_case, dead_code)]
            #vis fn #name #impl_generics() -> ::cappy::SingletonOf<#name #type_generics> #where_clause {
                ::cappy::SingletonOf::new()
            }
        }
    }
}

/// `cx.use_store(Type)` for `#[store]`. The value lives in that context.
fn singleton_impl(name: &Ident, generics: &Generics, fields: &[&Field]) -> TokenStream {
    let mut generics = generics.clone();
    {
        let predicates = &mut generics.make_where_clause().predicates;
        for field in fields {
            let ty = &field.ty;
            predicates.push(syn::parse_quote!(#ty: ::cappy::FieldInit));
        }
        predicates.push(syn::parse_quote!(Self: ::core::clone::Clone + 'static));
    }
    let (impl_generics, type_generics, where_clause) = generics.split_for_impl();
    let inits = fields.iter().map(|field| {
        let ty = &field.ty;
        quote!(<#ty as ::cappy::FieldInit>::field_init())
    });
    quote! {
        impl #impl_generics ::cappy::FieldInit for #name #type_generics #where_clause {
            fn field_init() -> Self {
                Self::new(#(#inits),*)
            }
        }

        impl #impl_generics ::cappy::Singleton for #name #type_generics #where_clause {
            fn create() -> Self {
                <Self as ::cappy::FieldInit>::field_init()
            }
        }
    }
}

/// Drops `Clone` and `Copy` when a derive is still on the token stream. The macro emits both,
/// and a second derive would conflict. Rustc sometimes applies a derive after this macro
/// without leaving it here; those call sites must not write `#[derive(Copy)]`.
fn without_clone_copy_derives(attrs: &[Attribute]) -> syn::Result<Vec<Attribute>> {
    let mut kept_attrs = Vec::with_capacity(attrs.len());
    for attr in attrs {
        if !attr.path().is_ident("derive") {
            kept_attrs.push(attr.clone());
            continue;
        }
        let paths: Punctuated<syn::Path, Token![,]> =
            attr.parse_args_with(Punctuated::parse_terminated)?;
        let original_len = paths.len();
        let kept: Vec<_> = paths
            .into_iter()
            .filter(|path| !path.is_ident("Clone") && !path.is_ident("Copy"))
            .collect();
        if kept.len() == original_len {
            kept_attrs.push(attr.clone());
        } else if !kept.is_empty() {
            kept_attrs.push(parse_quote!(#[derive(#(#kept),*)]));
        }
    }
    Ok(kept_attrs)
}

pub(crate) fn named_fields<'a>(
    input: &'a DeriveInput,
    macro_name: &str,
) -> syn::Result<Vec<&'a Field>> {
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new(
            input.ident.span(),
            format!("{macro_name} only supports structs with named fields"),
        ));
    };
    match &data.fields {
        Fields::Named(fields) => Ok(fields.named.iter().collect()),
        other => Err(syn::Error::new(
            other.span(),
            format!("{macro_name} only supports structs with named fields"),
        )),
    }
}

pub(crate) fn with_into_reactive(generics: &Generics) -> Generics {
    let mut generics = generics.clone();
    for param in generics.type_params_mut() {
        param.bounds.push(syn::parse_quote!(::cappy::IntoReactive));
    }
    generics
}

/// `IntoReactive` for a tracked struct. `copy_types` is unused here.
/// A `#[store]` struct derives [`Copy`](Copy) because each field handle is [`Copy`](Copy).
pub(crate) fn tracked_impls(
    name: &Ident,
    generics: &Generics,
    _copy_types: &[TokenStream],
) -> TokenStream {
    let (impl_generics, type_generics, where_clause) = generics.split_for_impl();
    quote! {
        impl #impl_generics ::cappy::IntoReactive for #name #type_generics #where_clause {
            type Output = Self;

            fn into_reactive(self) -> Self::Output {
                self
            }
        }

        impl #impl_generics ::cappy::RetirePlaceholder for #name #type_generics #where_clause {
            fn dispose_if_placeholder(self) {}
        }
    }
}

fn reactive_field(field: &Field) -> TokenStream {
    let vis = &field.vis;
    let name = field.ident.as_ref().expect("named field");
    let ty = &field.ty;
    let attrs = &field.attrs;
    quote! {
        #(#attrs)*
        #vis #name: <#ty as ::cappy::IntoReactive>::Output,
    }
}
