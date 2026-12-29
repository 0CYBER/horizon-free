/*!
Module responsible for calculating the offset and span for types.

There exists two types of layouts std140 and std430 (there's technically
two more layouts, shared and packed. Shared is not supported by spirv. Packed is
implementation dependent and for now it's just implemented as an alias to
std140).

The OpenGl spec (the layout rules are defined by the OpenGl spec in section
7.6.2.2 as opposed to the GLSL spec) uses the term basic machine units which are
equivalent to bytes.
*/

use alloc::vec::Vec;

use super::{
    ast::StructLayout,
    error::{Error, ErrorKind},
    Nesting, Result, Span,
};
use crate::{
    proc::Alignment, valid::MAX_TYPE_SIZE, FastHashMap, Handle, Scalar, Type, TypeInner,
    UniqueArena,
};

/// Struct with information needed for defining a struct member.
///
/// Returned by [`calculate_offset`].
#[derive(Debug)]
pub struct TypeAlignSpan {
    /// The handle to the type, this might be the same handle passed to
    /// [`calculate_offset`] or a new such a new array type with a different
    /// stride set.
    pub ty: Handle<Type>,
    /// The alignment required by the type.
    pub align: Alignment,
    /// The size of the type.
    pub span: u32,
}

/// Returns the type, alignment and span of a struct member according to a [`StructLayout`].
///
/// The functions returns a [`TypeAlignSpan`] which has a `ty` member this
/// should be used as the struct member type because for example arrays may have
/// to change the stride and as such need to have a different type.
///
/// When the layout rewrites the type (a padded stride or offset, or a
/// two-row std140 matrix becoming an array of columns), `value_types`
/// records the in-memory type against the declared type it came from, at
/// every level of nesting. A whole-value load of the in-memory type has to
/// be rebuilt part by part into the declared type; the two are not
/// interchangeable in the IR.
pub(super) fn calculate_offset(
    mut ty: Handle<Type>,
    meta: Span,
    layout: StructLayout,
    types: &mut UniqueArena<Type>,
    value_types: &mut FastHashMap<Handle<Type>, Handle<Type>>,
    errors: &mut Vec<Error>,
    nesting: Nesting,
) -> Result<TypeAlignSpan> {
    let declared = ty;
    // When using the std430 storage layout, shader storage blocks will be laid out in buffer storage
    // identically to uniform and shader storage blocks using the std140 layout, except
    // that the base alignment and stride of arrays of scalars and vectors in rule 4 and of
    // structures in rule 9 are not rounded up a multiple of the base alignment of a vec4.

    let (align, span) = match types[ty].inner {
        // 1. If the member is a scalar consuming N basic machine units,
        // the base alignment is N.
        TypeInner::Scalar(Scalar { width, .. }) => (Alignment::from_width(width), width as u32),
        // 2. If the member is a two- or four-component vector with components
        // consuming N basic machine units, the base alignment is 2N or 4N, respectively.
        // 3. If the member is a three-component vector with components consuming N
        // basic machine units, the base alignment is 4N.
        TypeInner::Vector {
            size,
            scalar: Scalar { width, .. },
        } => (
            Alignment::from(size) * Alignment::from_width(width),
            size as u32 * width as u32,
        ),
        // 4. If the member is an array of scalars or vectors, the base alignment and array
        // stride are set to match the base alignment of a single array element, according
        // to rules (1), (2), and (3), and rounded up to the base alignment of a vec4.
        TypeInner::Array { base, size, .. } => {
            let nesting = nesting.descend(meta)?;
            let info = calculate_offset(base, meta, layout, types, value_types, errors, nesting)?;

            let name = types[ty].name.clone();

            // See comment at the beginning of the function
            let (align, stride) = if StructLayout::Std430 == layout {
                (info.align, info.align.round_up(info.span))
            } else {
                let align = info.align.max(Alignment::MIN_UNIFORM);
                (align, align.round_up(info.span))
            };

            let span = match size {
                crate::ArraySize::Constant(size) => size.get().checked_mul(stride),
                crate::ArraySize::Pending(_) => unreachable!(),
                crate::ArraySize::Dynamic => Some(stride),
            }
            .filter(|span| *span <= MAX_TYPE_SIZE)
            .ok_or(Error {
                kind: ErrorKind::TypeTooLarge,
                meta,
            })?;

            let ty_span = types.get_span(ty);
            ty = types.insert(
                Type {
                    name,
                    inner: TypeInner::Array {
                        base: info.ty,
                        size,
                        stride,
                    },
                },
                ty_span,
            );

            (align, span)
        }
        // 5. If the member is a column-major matrix with C columns and R rows, the
        // matrix is stored identically to an array of C column vectors with R
        // components each, according to rule (4)
        // TODO: Row major matrices
        TypeInner::Matrix {
            columns,
            rows,
            scalar,
        } => {
            let mut align = Alignment::from(rows) * Alignment::from_width(scalar.width);

            // See comment at the beginning of the function
            if StructLayout::Std430 != layout {
                align = align.max(Alignment::MIN_UNIFORM);
                // Do the f16 test first, as it's more specific
                if scalar == Scalar::F16 {
                    errors.push(Error {
                        kind: ErrorKind::UnsupportedF16MatrixInStd140 {
                            columns: columns as u8,
                            rows: rows as u8,
                        },
                        meta,
                    });
                }
                if layout == StructLayout::Std140Uniform
                    && rows == crate::VectorSize::Bi
                    && scalar == Scalar::F32
                {
                    // A matrix in the IR has no stride field. Use the equivalent
                    // array of columns in memory, including inside arrays and
                    // structs. GLSL arrays are anonymous; naming this one for its
                    // value type keeps it distinct from a real vec2[C] in the
                    // type arena; `value_types` lets Context recover the
                    // matrix on load.
                    let base = types.insert(
                        Type {
                            name: None,
                            inner: TypeInner::Vector { size: rows, scalar },
                        },
                        meta,
                    );
                    ty = types.insert(
                        Type {
                            name: Some(alloc::format!("mat{}x2", columns as u32)),
                            inner: TypeInner::Array {
                                base,
                                size: crate::ArraySize::Constant(
                                    core::num::NonZeroU32::new(columns as u32).unwrap(),
                                ),
                                stride: align.round_up(rows as u32 * scalar.width as u32),
                            },
                        },
                        meta,
                    );
                } else if rows == crate::VectorSize::Bi {
                    errors.push(Error {
                        kind: ErrorKind::UnsupportedMatrixWithTwoRowsInStd140 {
                            columns: columns as u8,
                        },
                        meta,
                    });
                }
            }

            (align, align * columns as u32)
        }
        TypeInner::Struct { ref members, .. } => {
            let nesting = nesting.descend(meta)?;
            let mut span = 0;
            let mut align = Alignment::ONE;
            let mut members = members.clone();
            let name = types[ty].name.clone();

            for member in members.iter_mut() {
                let info =
                    calculate_offset(member.ty, meta, layout, types, value_types, errors, nesting)?;

                let member_alignment = info.align;
                span = member_alignment.round_up(span);
                align = member_alignment.max(align);

                member.ty = info.ty;
                member.offset = span;

                span = span
                    .checked_add(info.span)
                    .filter(|span| *span <= MAX_TYPE_SIZE)
                    .ok_or(Error {
                        kind: ErrorKind::TypeTooLarge,
                        meta,
                    })?;
            }

            span = align.round_up(span);
            if span > MAX_TYPE_SIZE {
                return Err(Error {
                    kind: ErrorKind::TypeTooLarge,
                    meta,
                });
            }

            let ty_span = types.get_span(ty);
            ty = types.insert(
                Type {
                    name,
                    inner: TypeInner::Struct { members, span },
                },
                ty_span,
            );

            (align, span)
        }
        _ => {
            errors.push(Error {
                kind: ErrorKind::SemanticError("Invalid struct member type".into()),
                meta,
            });
            (Alignment::ONE, 0)
        }
    };

    if ty != declared {
        value_types.insert(ty, declared);
    }

    Ok(TypeAlignSpan { ty, align, span })
}
