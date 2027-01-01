//! The arguments of a call by name, for the objects the engine itself answers for.
use calcvba_runtime::Variant;

/// Puts arguments, each a name and a value where given, in the order of `parameters`. The error is
/// VBA's number.
pub(super) fn ordered<'a, const N: usize>(
    args: impl IntoIterator<Item = (Option<&'a str>, Option<&'a Variant>)>,
    parameters: [&str; N],
) -> Result<[Option<&'a Variant>; N], i32> {
    let mut values = [None; N];
    let mut supplied = [false; N];
    let mut next = 0;
    for (name, value) in args {
        let index = if let Some(name) = name {
            parameters
                .iter()
                .position(|parameter| name.eq_ignore_ascii_case(parameter))
                .ok_or(448)?
        } else {
            while next < N && supplied[next] {
                next += 1;
            }
            if next == N {
                return Err(450);
            }
            next
        };
        if supplied[index] {
            return Err(450);
        }
        supplied[index] = true;
        values[index] = value;
    }
    Ok(values)
}
