use crate::io::Packet;

pub(super) fn read_recolours_into(
    dat: &mut Packet,
    recol_s: &mut Option<Vec<u16>>,
    recol_d: &mut Option<Vec<u16>>,
) {
    let count = dat.g1();
    let mut sources = Vec::with_capacity(count as usize);
    let mut destinations = Vec::with_capacity(count as usize);
    for _ in 0..count {
        sources.push(dat.g2() as u16);
        destinations.push(dat.g2() as u16);
    }
    *recol_s = Some(sources);
    *recol_d = Some(destinations);
}
