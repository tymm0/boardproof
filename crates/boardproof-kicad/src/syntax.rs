use boardproof_ir::PointNm;
use boardproof_sexpr::{Node, ParseError, parse_mm_to_nm};
pub(super) fn child<'d, 'a>(node: Node<'d, 'a>, name: &str) -> Option<Node<'d, 'a>> {
    node.children().find(|n| n.is_list(name))
}

pub(super) fn required<'d, 'a>(node: Node<'d, 'a>, name: &str) -> Result<Node<'d, 'a>, ParseError> {
    child(node, name).ok_or_else(|| ParseError::at(node.span(), format!("missing ({name} ...)")))
}

pub(super) fn argument<'d, 'a>(
    node: Node<'d, 'a>,
    index: usize,
) -> Result<Node<'d, 'a>, ParseError> {
    node.children()
        .nth(index + 1)
        .filter(|n| n.text().is_some())
        .ok_or_else(|| {
            ParseError::at(
                node.span(),
                format!("expected value for argument {}", index + 1),
            )
        })
}

pub(super) fn text_arg<'d>(node: Node<'d, '_>, index: usize) -> Result<&'d str, ParseError> {
    Ok(argument(node, index)?.text().expect("argument is a scalar"))
}

pub(super) fn length(node: Node<'_, '_>, index: usize) -> Result<i64, ParseError> {
    let arg = argument(node, index)?;
    parse_mm_to_nm(arg.text().expect("argument is a scalar"))
        .map_err(|e| ParseError::at(arg.span(), e.to_string()))
}

pub(super) fn point(node: Node<'_, '_>) -> Result<PointNm, ParseError> {
    Ok(PointNm::new(length(node, 0)?, length(node, 1)?))
}

pub(crate) fn tag<'d>(n: Node<'d, '_>) -> &'d str {
    n.children().next().and_then(Node::text).unwrap_or("")
}
pub(crate) fn scalar<'d>(n: Node<'d, '_>, i: usize) -> Option<&'d str> {
    n.children().nth(i + 1).and_then(Node::text)
}
pub(crate) fn value<'d>(n: Node<'d, '_>, key: &str) -> Option<&'d str> {
    child(n, key).and_then(|v| scalar(v, 0))
}

pub(crate) fn properties(n: Node<'_, '_>) -> boardproof_ir::Properties {
    n.children()
        .filter(|v| v.is_list("property"))
        .filter_map(|v| Some((scalar(v, 0)?.into(), scalar(v, 1)?.into())))
        .collect()
}
