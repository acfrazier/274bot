//! The cockpit's one stylesheet: the phosphor scope's frame and the
//! inventory thumbnails' tiles. Everything else is Tern's own look.

/// Installed on the surface as sheet `274bot`; Tern scopes its selectors to
/// the surface.
pub const CSS: &str = "\
.sf-image[data-role='scope'] {
	background: #050505;
	border-radius: 8px;
	box-shadow: inset 0 0 0 1px var(--l2), inset 0 0 28px rgba(255, 176, 48, 0.07);
}
.sf-image[data-role='scope'] .sf-img-over {
	padding: 8px 10px;
	gap: 6px;
}
.sf-image[data-role='thumb'] {
	background: #050505;
	border-radius: 6px;
	flex: none;
}
.sf-image[data-role='thumb'] .sf-img-over {
	padding: 2px 4px;
	gap: 0;
	font-size: 10px;
}
";
