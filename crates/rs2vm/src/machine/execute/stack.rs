use super::*;

pub(in crate::machine) fn pop(st: &mut State) -> Result<Value, End> {
    st.ints
        .pop()
        .ok_or_else(|| unsupported(st.at, "int stack underflow"))
}
pub(in crate::machine) fn pop_text(st: &mut State) -> Result<Text, End> {
    st.strings
        .pop()
        .ok_or_else(|| unsupported(st.at, "string stack underflow"))
}
/// PROJANIM_MAP (ServerOps.ts:203-211) is the largest fixed command: nine integers.
pub(in crate::machine) struct Args {
    values: [Value; 9],
    len: usize,
}
impl std::ops::Deref for Args {
    type Target = [Value];
    fn deref(&self) -> &Self::Target {
        &self.values[..self.len]
    }
}
pub(in crate::machine) fn pop_args(st: &mut State, n: usize) -> Result<Args, End> {
    if n > 9 {
        return Err(unsupported(
            st.at,
            "command integer arity exceeds the closed inventory",
        ));
    }
    let start = st
        .ints
        .len()
        .checked_sub(n)
        .ok_or_else(|| unsupported(st.at, "int stack underflow"))?;
    let mut args = Args {
        values: [Value::Known(0); 9],
        len: n,
    };
    args.values[..n].copy_from_slice(&st.ints[start..]);
    st.ints.truncate(start);
    Ok(args)
}
pub(in crate::machine) fn pop_array<const N: usize>(st: &mut State) -> Result<[Value; N], End> {
    let start = st
        .ints
        .len()
        .checked_sub(N)
        .ok_or_else(|| unsupported(st.at, "int stack underflow"))?;
    let mut args = [Value::Known(0); N];
    args.copy_from_slice(&st.ints[start..]);
    st.ints.truncate(start);
    Ok(args)
}
pub(in crate::machine) fn known(st: &State, arena: &Arena, value: Value) -> Option<i32> {
    domains::known(arena, &st.domains, value)
}
pub(in crate::machine) fn jump(st: &mut State, offset: i32) -> Result<(), End> {
    let at = st.at;
    let frame = st
        .frames
        .last_mut()
        .ok_or_else(|| engine(at, "branch without frame"))?;
    frame.pc = frame
        .pc
        .checked_add(offset)
        .ok_or_else(|| engine(at, "branch overflow"))?;
    Ok(())
}
