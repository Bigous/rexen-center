//! SOAP 1.1 envelopes and faults of the vim25 API.

use roxmltree::Node;

use crate::error::{Error, Result};
use crate::xml::{self, child, child_text};

/// Longest text of a server's error message that is kept.
const MAX_MESSAGE: usize = 1000;

/// The request for `method`. `arguments` are its parameters as XML, in the
/// order of the schema: vim25 parameters and data objects are sequences, and
/// servers refuse elements that are out of order.
pub(crate) fn envelope(method: &str, arguments: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <soapenv:Envelope xmlns:soapenv=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" \
         xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\
         <soapenv:Body><{method} xmlns=\"urn:vim25\">{arguments}</{method}></soapenv:Body>\
         </soapenv:Envelope>"
    )
}

/// The `<…Response>` element of an answer to `method`, or the fault it
/// reports. Anything that is not a SOAP answer is [`Error::NotVsphere`].
pub(crate) fn response<'a, 'i>(
    document: &'a roxmltree::Document<'i>,
    method: &str,
) -> Result<Node<'a, 'i>> {
    let root = document.root_element();
    let body = (root.tag_name().name() == "Envelope")
        .then(|| child(root, "Body"))
        .flatten()
        .ok_or_else(|| Error::NotVsphere("it does not answer SOAP requests".to_owned()))?;
    if let Some(fault) = child(body, "Fault") {
        return Err(fault_error(fault));
    }
    body.children()
        .find(|n| n.tag_name().name().strip_suffix("Response") == Some(method))
        .ok_or_else(|| Error::Protocol(format!("no result for {method}")))
}

/// Turns a `<Fault>` into an error.
fn fault_error(fault: Node<'_, '_>) -> Error {
    let message = child_text(fault, "faultstring").unwrap_or_default().trim();
    let detail = child(fault, "detail").and_then(|d| d.children().find(Node::is_element));
    let kind = detail.map(fault_kind).unwrap_or_default();
    typed_fault(&kind, message, detail)
}

/// The vim25 type of a fault's detail: `<InvalidLoginFault
/// xsi:type="InvalidLogin"/>`; the element's name if the type is missing.
fn fault_kind(detail: Node<'_, '_>) -> String {
    match xml::xsi_type(detail) {
        "" => {
            let name = detail.tag_name().name();
            name.strip_suffix("Fault").unwrap_or(name).to_owned()
        }
        kind => kind.to_owned(),
    }
}

/// The error for the fault type `kind`.
pub(crate) fn typed_fault(kind: &str, message: &str, detail: Option<Node<'_, '_>>) -> Error {
    match kind {
        "InvalidLogin" => Error::WrongLogin,
        "NotAuthenticated" => Error::SessionExpired,
        "NoPermission" => Error::NoPermission {
            privilege: detail
                .and_then(|d| child_text(d, "privilegeId"))
                .map(str::to_owned),
        },
        _ => Error::Fault {
            kind: if kind.is_empty() {
                "unknown fault".to_owned()
            } else {
                kind.chars().take(100).collect()
            },
            message: message.chars().take(MAX_MESSAGE).collect(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error_of(detail: &str) -> Error {
        let text = format!(
            "<S:Envelope xmlns:S=\"http://schemas.xmlsoap.org/soap/envelope/\" \
             xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><S:Body><S:Fault>\
             <faultcode>ServerFaultCode</faultcode><faultstring>Oops &amp; more</faultstring>\
             <detail>{detail}</detail></S:Fault></S:Body></S:Envelope>"
        );
        let doc = xml::parse(&text).unwrap();
        response(&doc, "Login").unwrap_err()
    }

    #[test]
    fn faults_are_typed() {
        let e = error_of("<InvalidLoginFault xmlns=\"urn:vim25\" xsi:type=\"InvalidLogin\"/>");
        assert!(matches!(e, Error::WrongLogin));
        let e = error_of("<NotAuthenticatedFault xmlns=\"urn:vim25\"/>");
        assert!(matches!(e, Error::SessionExpired));
        let e = error_of(
            "<NoPermissionFault xmlns=\"urn:vim25\" xsi:type=\"NoPermission\">\
             <privilegeId>System.View</privilegeId></NoPermissionFault>",
        );
        assert!(
            matches!(e, Error::NoPermission { privilege: Some(ref p) } if p == "System.View"),
            "{e:?}"
        );
        let e = error_of("<x:Fault xmlns:x=\"urn:vim25\" xsi:type=\"x:InvalidProperty\"/>");
        assert!(
            matches!(e, Error::Fault { ref kind, ref message }
                if kind == "InvalidProperty" && message == "Oops & more"),
            "{e:?}"
        );
        assert!(matches!(error_of(""), Error::Fault { .. }));
    }

    #[test]
    fn other_documents_are_not_vsphere() {
        let doc = xml::parse("<html><body>hello</body></html>").unwrap();
        assert!(matches!(response(&doc, "Login"), Err(Error::NotVsphere(_))));
    }
}
