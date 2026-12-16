-- A template can supply glass decorations without owning any navigation or chat code.
export type Glass = {
	enabled: () -> boolean,
	clear: () -> boolean,
	blur: () -> number,
	theme: (base: { [string]: any }?) -> { [string]: any }?,
	window_background: () -> string,
	sky: () -> Node,
	rim: () -> Node,
	composer: (new_chat: () -> boolean, hidden: () -> boolean) -> {
		frame: Node,
		move: (e: any) -> (),
		hover: (inside: boolean) -> (),
	},
}

return {} :: { glass: Glass? }
