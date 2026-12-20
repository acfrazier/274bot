use super::super::config_377::{
    Cache377, FloType377, IdkType377, LocType377, NpcType377, ObjType377, SeqType377, SpotType377,
    VarbitType377, VarpType377,
};
use super::super::flo_type::FloType;
use super::super::idk_type::IdkType;
use super::super::loc_type::{LocMorph, LocType};
use super::super::npc_type::NpcType;
use super::super::obj_type::ObjType;
use super::super::seq_type::SeqType;
use super::super::spot_type::SpotType;
use super::super::varbit_type::VarBitType;
use super::super::varp_type::VarpType;
use super::super::Cache;
use super::{
    CacheFields377, MorphTable377, NpcFields377, ObjFields377, SeqFields377, VarbitFields377,
    VarpFields377,
};

pub(super) fn adapt_config_377(decoded: Cache377) -> Result<(Cache, CacheFields377), String> {
    let (objs, obj_fields) = adapt_objs_377(decoded.objs)?;
    let (npcs, npc_fields) = adapt_pair_table(decoded.npcs, into_npc_parts);
    let (locs, loc_morphs) = adapt_locs_377(decoded.locs);
    let (seqs, seq_fields) = adapt_pair_table(decoded.seqs, into_seq_parts);
    let (varps, varp_fields) = adapt_pair_table(decoded.varps, into_varp_parts);
    let (varbits, varbit_fields) = adapt_pair_table(decoded.varbits, into_varbit_parts);

    Ok((
        Cache {
            objs,
            npcs,
            locs,
            loc_morphs,
            flos: convert_vec(decoded.flos),
            idks: convert_vec(decoded.idks),
            seqs,
            spots: convert_vec(decoded.spots),
            varbits,
            varps,
            revision_377: None,
        },
        CacheFields377 {
            objs: obj_fields,
            npcs: npc_fields,
            seqs: seq_fields,
            varps: varp_fields,
            varbits: varbit_fields,
            tracked_varps: decoded.tracked_varps,
        },
    ))
}

fn adapt_pair_table<S, R, F>(
    items: Vec<S>,
    mut split: impl FnMut(S) -> (R, F),
) -> (Vec<R>, Vec<F>) {
    let mut runtime = Vec::with_capacity(items.len());
    let mut fields = Vec::with_capacity(items.len());
    for item in items {
        let (entry, extra) = split(item);
        runtime.push(entry);
        fields.push(extra);
    }
    (runtime, fields)
}

fn convert_vec<S, T: From<S>>(items: Vec<S>) -> Vec<T> {
    items.into_iter().map(T::from).collect()
}

fn adapt_objs_377(objs: Vec<ObjType377>) -> Result<(Vec<ObjType>, Vec<ObjFields377>), String> {
    let (mut runtime_objs, fields) = adapt_pair_table(objs, into_obj_parts);
    apply_certificates_377(&mut runtime_objs)?;
    Ok((runtime_objs, fields))
}

fn adapt_locs_377(locs: Vec<LocType377>) -> (Vec<LocType>, Vec<(usize, LocMorph)>) {
    let mut runtime_locs = Vec::with_capacity(locs.len());
    let mut loc_morphs = Vec::new();
    for (id, loc) in locs.into_iter().enumerate() {
        let (loc, morph) = into_loc_parts(loc);
        runtime_locs.push(loc);
        if let Some(morph) = morph {
            loc_morphs.push((id, morph));
        }
    }
    (runtime_locs, loc_morphs)
}

fn raw_bytes_to_string(bytes: Option<Vec<u8>>) -> String {
    bytes
        .unwrap_or_default()
        .into_iter()
        .map(char::from)
        .collect()
}

fn into_obj_parts(source: ObjType377) -> (ObjType, ObjFields377) {
    let fields = ObjFields377 {
        field_854: source.field_854,
    };
    (source.into(), fields)
}

fn into_seq_parts(source: SeqType377) -> (SeqType, SeqFields377) {
    let fields = SeqFields377 {
        reserved: source.reserved,
    };
    (source.into(), fields)
}

fn into_npc_parts(source: NpcType377) -> (NpcType, NpcFields377) {
    let morph_varbit = source.morph_varbit;
    let morph_varp = source.morph_varp;
    let runtime = NpcType {
        id: source.id,
        name: source.name,
        desc: raw_bytes_to_string(source.desc),
        size: source.size,
        model: source.model,
        head: source.head,
        readyanim: source.readyanim,
        walkanim: source.walkanim,
        walkanim_b: source.walkanim_b,
        walkanim_r: source.walkanim_r,
        walkanim_l: source.walkanim_l,
        recol_s: source.recol_s,
        recol_d: source.recol_d,
        op: source
            .op
            .map_or_else(Vec::new, |actions| actions.into_iter().collect()),
        minimap: source.minimap,
        vislevel: source.vislevel,
        resizeh: source.resizeh,
        resizev: source.resizev,
        alwaysontop: source.alwaysontop,
        ambient: source.ambient,
        contrast: source.contrast,
        headicon: source.headicon,
        turnspeed: source.turnspeed,
    };
    let fields = NpcFields377 {
        field_1451: source.field_1451,
        field_1430: source.field_1430,
        field_1440: source.field_1440,
        field_1434: source.field_1434,
        morph: source.morphs.map(|targets| MorphTable377 {
            varbit: morph_varbit,
            varp: morph_varp,
            targets,
        }),
    };
    (runtime, fields)
}

fn into_loc_parts(source: LocType377) -> (LocType, Option<LocMorph>) {
    let morph_varbit = source.morph_varbit;
    let morph_varp = source.morph_varp;
    let runtime = LocType {
        id: source.id,
        model: source.model,
        shape: source.shape,
        name: source.name,
        desc: raw_bytes_to_string(source.desc),
        recol_s: source.recol_s,
        recol_d: source.recol_d,
        width: source.width,
        length: source.length,
        blockwalk: source.blockwalk,
        blockrange: source.blockrange,
        active: source.active,
        hillskew: source.hillskew,
        sharelight: source.sharelight,
        occlude: source.occlude,
        anim: source.anim,
        wallwidth: source.wallwidth,
        ambient: source.ambient,
        contrast: source.contrast,
        op: source
            .op
            .map_or_else(Vec::new, |actions| actions.into_iter().collect()),
        mapfunction: source.mapfunction,
        mapscene: source.mapscene,
        mirror: source.mirror,
        shadow: source.shadow,
        resizex: source.resizex,
        resizey: source.resizey,
        resizez: source.resizez,
        offsetx: source.offsetx,
        offsety: source.offsety,
        offsetz: source.offsetz,
        forceapproach: source.forceapproach,
        forcedecor: source.forcedecor,
        breakroutefinding: source.breakroutefinding,
        raiseobject: source.raiseobject,
    };
    let morph = source.morphs.map(|targets| LocMorph {
        varbit: morph_varbit,
        varp: morph_varp,
        targets,
    });
    (runtime, morph)
}

fn into_varp_parts(source: VarpType377) -> (VarpType, VarpFields377) {
    (
        VarpType {
            clientcode: source.clientcode,
        },
        VarpFields377 {
            code1: source.code1,
            code2: source.code2,
            tracked: source.tracked,
            code4: source.code4,
            code6: source.code6,
            code7: source.code7,
            scope: source.scope,
            transmit: source.transmit,
            code12: source.code12,
            code14: source.code14,
            debugname: source.debugname,
        },
    )
}

fn into_varbit_parts(source: VarbitType377) -> (VarBitType, VarbitFields377) {
    (
        VarBitType {
            basevar: source.basevar,
            startbit: source.startbit,
            endbit: source.endbit,
            debugname: source.debugname.unwrap_or_default(),
        },
        VarbitFields377 {
            transmit: source.transmit,
            code3: source.code3,
            code4: source.code4,
            code5: source.code5,
        },
    )
}

fn apply_certificates_377(objs: &mut [ObjType]) -> Result<(), String> {
    let mut state = vec![0u8; objs.len()];
    for id in 0..objs.len() {
        resolve_certificate_377(id, objs, &mut state)?;
    }
    Ok(())
}

fn resolve_certificate_377(
    id: usize,
    objs: &mut [ObjType],
    state: &mut [u8],
) -> Result<(), String> {
    match state.get(id).copied() {
        Some(2) => return Ok(()),
        Some(1) => return Err(format!("object certificate cycle at id {id}")),
        Some(0) => {}
        _ => return Err(format!("object certificate id {id} is out of range")),
    }
    state[id] = 1;

    let (template_id, link_id) = (objs[id].certtemplate, objs[id].certlink);
    if template_id != -1 {
        let template_index = usize::try_from(template_id)
            .ok()
            .filter(|&index| index < objs.len())
            .ok_or_else(|| {
                format!("object {id} certificate template {template_id} is out of range")
            })?;
        let link_index = usize::try_from(link_id)
            .ok()
            .filter(|&index| index < objs.len())
            .ok_or_else(|| format!("object {id} certificate link {link_id} is out of range"))?;
        resolve_certificate_377(template_index, objs, state)?;
        resolve_certificate_377(link_index, objs, state)?;

        let template = objs[template_index].clone();
        let link = objs[link_index].clone();
        apply_certificate_fields_377(&mut objs[id], &template, &link)?;
    }
    state[id] = 2;
    Ok(())
}

fn apply_certificate_fields_377(
    certificate: &mut ObjType,
    template: &ObjType,
    link: &ObjType,
) -> Result<(), String> {
    let first = link
        .name
        .chars()
        .next()
        .ok_or_else(|| "certificate link has an empty name".to_owned())?;
    // Client-Java 377 ObjType.method224 checks uppercase ASCII vowels.
    let article = if matches!(first, 'A' | 'E' | 'I' | 'O' | 'U') {
        "an"
    } else {
        "a"
    };

    certificate.model = template.model;
    certificate.zoom2d = template.zoom2d;
    certificate.xan2d = template.xan2d;
    certificate.yan2d = template.yan2d;
    certificate.zan2d = template.zan2d;
    certificate.xof2d = template.xof2d;
    certificate.yof2d = template.yof2d;
    certificate.recol_s.clone_from(&template.recol_s);
    certificate.recol_d.clone_from(&template.recol_d);
    certificate.name.clone_from(&link.name);
    certificate.members = link.members;
    certificate.cost = link.cost;
    certificate.desc = format!("Swap this note at any bank for {article} {}.", link.name);
    certificate.stackable = true;
    Ok(())
}

impl From<ObjType377> for ObjType {
    fn from(source: ObjType377) -> Self {
        Self {
            id: source.id,
            model: source.model,
            name: source.name.unwrap_or_default(),
            desc: raw_bytes_to_string(source.desc),
            recol_s: source.recol_s,
            recol_d: source.recol_d,
            zoom2d: source.zoom2d,
            xan2d: source.xan2d,
            yan2d: source.yan2d,
            zan2d: source.zan2d,
            xof2d: source.xof2d,
            yof2d: source.yof2d,
            stackable: source.stackable,
            cost: source.cost,
            members: source.members,
            op: source.op.unwrap_or_default(),
            iop: source.iop.unwrap_or_default(),
            manwear: source.manwear,
            manwear2: source.manwear2,
            manwear_offset: source.manwear_offset,
            womanwear: source.womanwear,
            womanwear2: source.womanwear2,
            womanwear_offset: source.womanwear_offset,
            manwear3: source.manwear3,
            womanwear3: source.womanwear3,
            manhead: source.manhead,
            manhead2: source.manhead2,
            womanhead: source.womanhead,
            womanhead2: source.womanhead2,
            countobj: source.countobj.map(Vec::from),
            countco: source.countco.map(Vec::from),
            certlink: source.certlink,
            certtemplate: source.certtemplate,
            resizex: source.resizex,
            resizey: source.resizey,
            resizez: source.resizez,
            ambient: source.ambient,
            contrast: source.contrast,
            team: source.team,
        }
    }
}

impl From<NpcType377> for NpcType {
    fn from(source: NpcType377) -> Self {
        into_npc_parts(source).0
    }
}

impl From<LocType377> for LocType {
    fn from(source: LocType377) -> Self {
        into_loc_parts(source).0
    }
}

impl From<SeqType377> for SeqType {
    fn from(source: SeqType377) -> Self {
        Self {
            num_frames: source.num_frames,
            frames: Some(source.frames),
            iframes: Some(source.iframes),
            delay: Some(source.delay),
            loops: source.loops,
            walkmerge: source.walkmerge,
            reachforward: source.reachforward,
            priority: source.priority,
            replaceheldleft: source.replaceheldleft,
            replaceheldright: source.replaceheldright,
            maxloops: source.maxloops,
            preanim_move: source.preanim_move,
            postanim_move: source.postanim_move,
            duplicatebehaviour: source.duplicatebehaviour,
        }
    }
}

impl From<FloType377> for FloType {
    fn from(source: FloType377) -> Self {
        Self {
            colour: source.colour,
            texture: source.texture,
            overlay: source.overlay,
            occlude: source.occlude,
            debugname: source.debugname.unwrap_or_default(),
            hue: source.hue,
            saturation: source.saturation,
            lightness: source.lightness,
            chroma: source.chroma,
            underlay_hue: source.underlay_hue,
            overlay_hsl: source.overlay_hsl,
        }
    }
}

impl From<IdkType377> for IdkType {
    fn from(source: IdkType377) -> Self {
        Self {
            part: source.r#type,
            model: source.models,
            recol_s: source.recol_s,
            recol_d: source.recol_d,
            head: source.heads,
            disable: source.disable,
        }
    }
}

impl From<SpotType377> for SpotType {
    fn from(source: SpotType377) -> Self {
        Self {
            id: source.index as i32,
            model: source.model,
            anim: source.anim,
            seq: source.seq,
            recol_s: source.recol_s.map(|colour| colour as u16),
            recol_d: source.recol_d.map(|colour| colour as u16),
            resizeh: source.resizeh,
            resizev: source.resizev,
            angle: source.orientation,
            ambient: source.ambient,
            contrast: source.contrast,
        }
    }
}
