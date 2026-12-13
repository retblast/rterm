# Meniscus — a design language for the suite

Working draft v0.5 · 12 December 2026 · Rust + GPUI implementation direction · ‘Meniscus’ remains a working title · grown out of the rcodE mocks

## 0. On one page

- **One rule:** the material of a surface says how often you look at it. Rarely looked at → transparent glass. Worked in constantly → solid paper. The one thing a screen is for → a droplet. Here for a moment → frost.
- **Shapes carry meaning:** circles and pills mean *do the main thing*; rounded rectangles mean *tools*; paper means *work*.
- **Motion carries relationships:** things flow into one another like water. They merge, split, stretch and emerge instead of blinking in and out.
- **Three specimen sheets** accompany this document: foundations, components, and motion (animated). This text explains the reasoning and holds the numbers.
- **Provenance tags:** values marked *(rcodE)* are carried over from the editor mocks and were built and checked there; values marked *(new)* are proposals written for this language and have not been tried in an app yet; rules marked *(new, rshell)* are rshell’s own decisions for its shell surfaces.

## 1. The attention rule

Most interfaces give every surface the same weight. Meniscus assigns material by **attention**: how long eyes rest on a thing, and how often hands touch it. Transparency is a gift to things you barely look at, because they stop competing with the work. Solidity is a gift to things you live in, because they stay crisp and legible for hours.

| Material | Attention it gets | Typical members | How it behaves |
|---|---|---|---|
| Ambient glass | glanced at, almost never touched | status bar, window margins, the strip around the tabs | transparent and blurred; quiet text; asks for nothing |
| Utility glass | scanned, sometimes clicked | sidebars, file trees, navigation lists | glass, but denser so rows stay legible |
| Paper | read or typed into for minutes | editor page, active tab, text inputs, dialogs | opaque, warm white, crisp edge, casts a shadow |
| Droplet | the single thing to do | Run, Save, Add, window close | pill or circle with rich optics (section 4) |
| Frost | exists for seconds | menus, popovers, tooltips, toasts | see-through, blurred, anchored to its source |

### 1.1 How to classify any element

Ask in this order and stop at the first yes:

1. Does it disappear on its own or on the next click (menu, popover, tooltip, toast)? → **frost**.
2. Do eyes rest on it for more than a few seconds, or do hands work inside it (document, input, active tab, dialog)? → **paper**.
3. Is it the main action of this view? → **droplet**.
4. Otherwise it is chrome. If it lists things you pick from → **utility glass**; if it only reports state or frames the work → **ambient glass**.

### 1.2 Budget rules *(new)*

- One paper surface dominates a window. Small paper objects (tabs, inputs, dialogs) are fine, but there is one page.
- At most one or two droplets per view. If everything is a droplet, nothing is.
- Paper never sits directly on paper without a shadow.
- Glass is never stacked on glass (blur on blur is muddy). The only glass over glass is transient frost.
- Keep paper under roughly 60% of the window area, so the glass still reads as the frame around it.

### 1.3 Where this already exists

rcodE is the first application of the rule: the editor page, the tabs and the terminal card are paper; the sidebar, the status bar and the margins are glass; Run and the window close button are droplets; every menu and popover is frost. The sheets show each of those side by side.

## 2. Materials

### 2.1 Glass *(rcodE)*

| Token | Value |
|---|---|
| Blur | Gaussian σ 26 on whatever is behind the window |
| Saturation | ×1.25 after blur |
| Base tint (§5.1) | #FAFAF9 at 52% over the whole window |
| Utility layer | extra base tint #ECEEF2 at 27% (sidebar), so lists sit on a denser, cooler surface |
| Rim | inner 1 px white 70%; outer 1 px black 12% |
| Edge between glass areas | hairline pair: black 7% beside white 55% |
| Text on glass | #4B5052 and #6E7274, a step darker than the inks used on paper |

In an application the blur comes from the compositor behind a transparent window (for example KDE’s blur-behind, or the blur of a Wayland compositor such as Hyprland), or from an in-app blur of the application’s own wallpaper layer. Only the window background is glass; content never is.

### 2.2 Paper *(rcodE)*

| Token | Value |
|---|---|
| Fill | #FFFEFC (empty or inactive areas: #F5F3EF; inactive tab: #EAE8E2) |
| Edge | 1 px black 8% |
| Radius | 14 |
| Shadow | σ 16, offset y 10, black 26%, plus σ 3, offset y 1.5, black 20% |
| Tabs | all the same height; the active tab is fused to the page by 8 px concave curves and never grows |

Paper is never translucent. If a paper surface needs to feel lighter, make it smaller, not clearer.

### 2.3 Frost *(rcodE)*

| Token | Value |
|---|---|
| Blur | σ 14 on what is directly behind it, saturation ×1.15 |
| Base tint (§5.1) | #FDFFFD at 50% (menus) or 54% (popovers); dark frost #2E3436 at 90% (tooltips) |
| Rim | white 80% plus black 12% (dark frost: white 18% plus black 35%) |
| Shadow | σ 16, y +12, black 20%, plus σ 3, y +2, black 16% |
| Anchoring | a popover opened from a control on a window edge opens inward with a 22×9 nub pointing at the control; the hamburger and rshell system menus are exempt |

Frost is always readable around itself: you can see what you were doing through it, which is why it may be transparent.

### 2.4 Fallbacks *(new)*

Transparency is decoration, never structure. Every material must degrade to something solid without changing the layout.

| Situation | Glass | Frost | Droplet |
|---|---|---|---|
| Reduced transparency (accessibility) | solid #ECEEF2; sidebar solid #E6E9EE | solid #F6F8FB, same rim and shadow | unchanged (it carries its own body) |
| Power saver or no blur available | keep the tint, drop the blur | keep the tint, drop the blur | drop the backdrop blur, keep layers |
| High contrast | solid, with a 1 px #2E3436 edge | solid, with a 1 px edge | add a 2 px accent-ink edge |

## 3. Shape language

| Shape | Meaning | Radius |
|---|---|---|
| Circle | icon-only main action | h ÷ 2 |
| Pill (stadium) | main action with a label | h ÷ 2 |
| Rounded rectangle | every other control, chips | 8 (chips, small), 10 (buttons and raised wells), 11 (fields) |
| Control group | segmented controls, button groups | 14 |
| Container | windows, pages, popovers, dialogs | 16 |
| Notebook tab | tabs | 10 on the top corners, 8 for the curves into the page |
| Pill track | a state, not an action (toggle) | h ÷ 2 |

**Concentric rule:** for an unclassified inset, the radius equals the container’s radius minus the padding between them (14 outside, 6 padding, 8 inside).

**Which shape?** Does it do the main thing here? Droplet. Does it flip a state? Pill track. Is it a tool or a secondary action? Rounded rectangle. Does it hold work? Paper.

A toggle is a pill but not a droplet: it shows a state and does not do the main thing, so it has no sheen or caustic, only its droplet-like knob.

## 4. The droplet

### 4.1 Anatomy *(new, built on rcodE’s Run button)*

Every droplet is the same eight layers, back to front. The numbers match the ‘Anatomy of a droplet’ diagram on the components sheet.

| # | Layer | Value |
|---|---|---|
| 8 | Shadow | σ 6, offset y 5, black 15%, plus a tight contact shadow σ 1.5, y 1, black 13% |
| 1 | Body | white underlay 40%, then a vertical gradient white 88% → 52% (hover 94% → 60%) |
| 2 | Accent wash | accent at 24% (danger and success 14%; neutral none) |
| 3 | Sheen | top half, inset 2 px, white 62% fading to 0 (hover 80%) |
| 4 | Glint | small tilted ellipse at about 27% across and 30% down, radial white 95% → 0, rotated −10° |
| 5 | Caustic | a bright crescent 3.4 px above the lower edge, 1.8 px, white fading 0 → 90% → 0 along its length |
| 6 | Rim light | 1.25 px stroke, white 98% at the top-left to 28% at the bottom-right, plus an outer hairline black 13% |
| 7 | Refraction edge | a 1 px ring inset 1.75 px in the accent-ink colour at 12% |

Label and icon sit on top: 13 px bold in the tone’s ink, icon 16 px, 8 px gap.

### 4.2 Sizes, tones and states

|  | Values |
|---|---|
| Sizes | L 40 (pill min width 128), M 32, S 24 tall; circles are the same heights |
| Tones | accent (default), neutral, danger, success; ink is accent-ink #1A5FB4, #2E3436, #C01C28, #1B7D3B |
| Rest | as in 4.1 |
| Hover | sheen and body brighter, glint 15% larger, wash +15% |
| Pressed | the side under the pointer dips into its contact shadow. The shade follows the pointer for the duration of the press and fades on release. The control keeps its dimensions and hitbox. |
| Focus | 2 px accent ring at 65% with a 3.5 px gap, plus a softer 2 px ring at 18% with a 6 px gap |
| Disabled | 50% opacity, no sheen, glint or caustic |
| Loading | the label is replaced by a 13 px spinner (arc, 1.8 px) in the tone’s ink; see motion study 6 |

### 4.3 Similar to, but not the same as, Apple’s Liquid Glass

Ideas we share, as publicly described: a translucent control that sits on top of content, a light rim, a highlight that gives the surface depth, and shapes that morph into one another. Where Meniscus deliberately differs:

1. **Material follows attention, not the platform.** Only the main action and transient surfaces get the rich treatment. Working surfaces are paper, and ambient surfaces are plain glass.
2. **Droplet optics, not a lens.** The cue is a water droplet resting on paper: a small glint at the top-left, a thin refraction edge, and a bright caustic crescent on the *lower* lip, where light focuses through a drop. There is no live refraction of the backdrop.
3. **Warm paper highlights.** Highlights are white with a paper-warm cast and the accent shows through the body as a wash, so the button reads as tinted water, not clear glass.
4. **Surface-tension motion.** Controls squash, stretch, merge and split with a visible neck (section 6), instead of only fading and scaling.
5. **Static-safe.** The whole look is built from gradients and strokes, so it renders in any toolkit and renderer; blur and shaders improve it but are not required.
6. **Paper beside glass.** The solid, shadowed paper next to glass is the signature of the suite; a glass-only interface would lose it.

## 5. Colour, type, icons and depth

### 5.1 Colour *(rcodE)*

| Role | Value |
|---|---|
| Paper / paper tab / empty paper | #FFFEFC / #EAE8E2 / #F5F3EF |
| Ink (on paper) | #2E3436, #656769, #939799 |
| Ink (on glass) | #4B5052, #6E7274 |
| Accent / accent ink | #3584E4 / #1A5FB4 |
| Selection / current line | #D4E3F6 / #F1F6FC |
| Danger / success / warning | #C01C28 (wash #F8E3E4) / #1B7D3B / #9A5F10 |
| Terminal | #242424 with #E4E4E0 text |

Light glass, utility glass and light frost take a subtle cast from the active accent. Mix 8% accent into each base tint in sRGB before applying opacity. The default blue (#3584E4) gives frost the desktop preview’s #EDF5FB base layer. When the active accent changes, mix again from the original bases. Use the wallpaper accent when enabled and available. Otherwise use the configured accent.

Keep paper, dark frost and solid accessibility fallbacks unchanged. Keep the base tint if the mix would make required text unreadable even at full opacity. Then check contrast over the actual backdrop.

Reserve full-strength accent for actions and selection. Keep status colours independent. Pair colour with another signal such as a bold label or an error icon.

#### Accent sources and coordinated colours

Settings > Appearance offers Theme, Blue `#3584E4`, Teal `#009192`, Green `#329652`, Amber `#D58D13`, Orange `#D04C25`, Rose `#CE4774`, Violet `#855CD6` and Slate `#607386`. Accept a custom opaque `#RRGGBB`. Use a name and a selected state with each swatch. Colour alone cannot indicate selection.

Use the wallpaper colour when enabled and available. Otherwise use the manual choice, then the theme. Theme clears the manual choice. Derive the droplet, selection, current line, selected segment, field focus, level fills and light surface tints from the active accent. Keep readable ink for very light colours. Recalculate from the base palette after every change. Preserve danger, success, warning, paper and dark tooltip colours. For independent role overrides, use [the theme manifest](../../tokens.md).

### 5.2 Type and icons

UI text is Cantarell (or the platform UI font): 15 px bold titles, 13 px body and labels, 12 px captions, 11 px micro captions. Code is JetBrains Mono 12.5 px on a 21.5 px line. Icons are Lucide at 1.6 px stroke with round caps and joins, drawn at their native sizes (10–16 px). Weight marks state: bold means active or selected.

### 5.3 Depth, back to front *(rcodE)*

1. Ground: the wallpaper or desktop.
2. Glass: the window, ambient and utility.
3. Paper: pages and tabs, lifted by shadow.
4. Droplets: controls floating on glass or paper.
5. Frost: transient layers, always on top, with the largest shadow.

Spacing steps: 4, 6, 8, 10, 12, 14, 18, 24. Hit targets are at least 28 px, ideally 32.

## 6. Motion language

### 6.1 Principles

1. **Continuity.** Nothing blinks. A thing that appears comes from somewhere; a thing that leaves goes somewhere.
2. **Surface tension.** Things that belong together join with a neck; things that separate let go with one.
3. **Leading edge first.** A moving object stretches: its front accelerates before its back.
4. **Behind glass.** Objects that pass behind glass are blurred and dimmed by it, never clipped (this is how rcodE’s mode switch works).
5. **Motion explains a relationship.** If you cannot say what a movement tells the user, remove it.
6. **Interruptible.** Every animation can reverse from its current state at any moment.
7. **Quiet by default.** Paper does not animate on its own; it only follows what the user does.

### 6.2 Tokens *(new)*

| Token | Value |
|---|---|
| Durations | micro 90 ms · small 160 ms · medium 260 ms · large 420 ms · hero 600 ms |
| Ease in-out | cubic in-out, cubic-bezier(0.65, 0, 0.35, 1) |
| Ease out | cubic out, cubic-bezier(0.33, 1, 0.68, 1) |
| Ease out with overshoot | s(u) = 1 + (k+1)(u−1)³ + k(u−1)²; k = 1.1 gives a 4.5% overshoot, k = 0.8 gives 2.4% |
| Spring (press release) | ω = 13 rad/s, damping 5.5 per second (damping ratio about 0.39) |

The motion sheet runs roughly three times slower than a shipping app so that each step is readable. In an app, scale its times by about one third and keep the shapes of the curves.

### 6.3 The six studies

The numbers below are exactly what the motion sheet does. Studies 1–6 are *(new)* except the sliding-behind and merging of buttons, which was designed for rcodE’s sidebar switcher.

| Study | What happens |
|---|---|
| 1. Press | Squash to 104.5% wide and 93% tall about the bottom centre in 120 ms (ease out). Release with the spring: scale = (1 + 0.045·q, 1 − 0.07·q) where q = e^(−5.5t)·cos(13t); the first overshoot swings to about −29% of the squash, so the button briefly stands slightly narrower and taller. A ripple ring leaves the touch point (radius 3 → 65 px over 1.1 s, white stroke fading from 90%). |
| 2. Merge and split | Two circles (48 px) move from 180 px apart to 40 px apart over 1.0 s (cubic in-out), hold 1.2 s, then separate over 1.0 s. While moving they are drawn as blobs through a blur (σ 6.5) followed by an alpha threshold (×24, −10), which creates the neck. The crisp droplets crossfade to blobs over 0.15 s before moving and back after. Icons stay crisp on top. |
| 3. Emerge | A popover starts as a 24 px circle at the top centre of its button, grows to full size in 0.7 s (ease out, k 1.1) while rising 20 px clear of the button, and is joined to the button by a neck. At the end it crossfades (0.15 s) to the crisp frosted popover and its content fades in over 0.35 s. Return takes 0.65 s (cubic in-out) after the content fades out. The button stays crisp on top throughout. |
| 4. Stretch | A toggle knob is a rounded rectangle between two independent edges. The leading edge follows cubic in-out of u × 1.18; the trailing edge follows cubic in-out of (u − 0.18) ÷ 0.82; travel takes 0.5 s. The accent track fills to the knob’s leading edge plus 4 px and fades out when the knob returns. |
| 5. Flow | A selection is one rounded rectangle (radius 8, white 82%, accent border 38%). Each move takes 0.7 s after a 0.5 s hold. The leading edge uses cubic out of u × 1.25 (it arrives at 80% of the time); the trailing edge uses cubic in-out of (u − 0.2) ÷ 0.8 (it starts 20% late). The right edge re-hugs the new row’s text. Row text crossfades between normal and bold-accent by how much of the row the selection covers. |
| 6. Pending | The droplet contracts from 150 to 48 px wide in 0.5 s (cubic in-out) while its label fades in 0.25 s. A spinner arc appears and turns 360° per 0.8 s. On completion the droplet expands over 0.5 s (ease out, k 0.8), shows a check and ‘Done’ in success ink, and a success-ink ripple grows from 24 to 80 px over 0.8 s. |

### 6.4 Choreography rules

- Stagger siblings by 30–50 ms and let the leader go first.
- Objects passing behind a glass element are blurred (about σ 3) and the glass shows a frosted backing (white 50%) while they do. In rcodE’s mode switch the Outline and Plugins buttons slide behind the status cluster this way before merging into the sidebar switcher.
- On paper, animate only transform and opacity. Geometry (width, height, radius) animates only on droplets, selections and blobs.
- **Pointer light.** Every glossy, frosted, blurred or translucent Meniscus surface responds to the pointer. Move the highlight across its rim or sheen. Concentrate the highlight on the hovered control and dim the nearby reflections. When the pointer leaves, ease the highlight back to its resting position. A passive surface uses the shared pointer position for its output without taking input. Under reduced motion, keep the resting light fixed.
- **Button and panel lighting.** Set the button highlight relative to the rim of its panel. On a thin surface such as the top bar, give the button a stronger share of that light so it reads together with the nearby rim.
- **Press depth.** Anchor the incoming light when the press starts. Move its reflection away from the pressed side. Reduce travel along the long axis and approach the rim smoothly. When the pointer moves during a press, ease the tilt from its visible position over the micro duration (90 ms by default). Follow the moving thumb in its own coordinates. Update the slider value immediately. Clip the reflection at the face boundary and return to the cursor on release. Controls recede as one projected surface with 4 px of depth and pointer-directed tilt. Their text, icons, face, and shadow share the same transform and keep their original hit bounds. Exposed panel background uses 30% strength. The panel face, blur outline, shadow, and light move on the 90 ms ease-out curve. A control press does not dip the panel. The top bar's background stays fixed.
- **Frost lighting.** Keep a broad wash at the top left. The optional Cursor halo adds a faint radial light where the pointer rests. It is off by default and is suppressed under reduced motion, reduced transparency, and high contrast.
- Budget *(new)*: at most three blobs in a merge at once; run the blur-and-threshold step only while a merge or emerge is moving, at half resolution; if a frame takes longer than about 8 ms, fall back to a plain morph of width, height and radius with no neck.

### 6.5 Reduced motion

Replace every study with a 120 ms crossfade between its end states. No squash, stretch, ripple or neck. The pending state shows a static arc and a label instead of a spinning one.

## 7. Component catalogue

| Component | Material | Shape | Motion |
|---|---|---|---|
| Window | glass | r 16 | none |
| Sidebar | utility glass | rows hug when selected | slides in with the page shift; selection flows |
| Status bar and chips | ambient glass | chips r 8 | chips can slide behind glass and merge into a switcher |
| Page, editor | paper | r 16 | scroll only |
| Tab | paper | notebook tab | active tab fuses to the page; reordering lets tabs flow past each other *(new)* |
| Primary action | droplet | pill or circle | press, loading, success |
| Secondary action | glass (or paper) | rounded rectangle r 9 | fill changes only |
| Ghost icon button | none until hover | r 9 | fill fades in |
| Segmented control | glass r 14 with a 10 px sliding selection | active segment is a mini droplet | the slider stretches like a knob *(new)* |
| Toggle | pill track with a droplet knob | pill | stretch (study 4) |
| Checkbox, radio | r 5 square; circle with a droplet dot | — | the dot grows from the centre *(new)* |
| Slider, progress | pill track, droplet thumb or flowing highlight | pill | the thumb stretches while dragged; the highlight flows *(new)* |
| Text input | opaque paper with a neutral edge and a shallow inset shadow | r 11 | a single blue edge and a soft halo appear on focus |
| List and tree rows | utility glass | selection hugs; folder hover is full width | selection flows (study 5) |
| Menu, popover | frost | r 16, anchor per §2.3 | emerges from its control (study 3) |
| Tooltip | dark frost | r 8 | 90 ms fade with a 4 px rise *(new)* |
| Toast | frost | pill | rises from the bottom edge and leaves the same way *(new)* |
| Dialog | paper over dimmed glass | r 16; the answer is a droplet | grows from its trigger when it has one *(new)* |

### 7.1 Shell surfaces *(new, rshell)*

A desktop shell has surfaces an editor does not: a bar that never closes, a dock, an on-screen display, notifications and a greeter. Each rule below applies the attention rule to one of them.

- **Action buttons.** Use a softly tinted face and one moving highlight. Give Lock, Log Out, and Apply Wallpaper the same finish, with the danger tone for Log Out. Use a 14 px semibold label, 14 px horizontal padding, and a 30 px minimum height, as shown by the right-hand Meniscus controls preview. Use one diffuse shadow under the droplet. At rest it uses σ 3, y 1, black 9%. During a press it uses σ 2.5, y 0.5, black 7%. The pressed side darkens toward the contact point. Under reduced motion the pressed fill crossfades in place. *(new, rshell)*
- **Dock.** The persistent dock is utility glass. It is frost only when it is revealed from the screen edge, because then it exists for seconds. *(new, rshell)*
- **On-screen display.** The OSD is a single-line frost pill under the bar. An error uses the danger tone, danger ink with an icon, never colour alone. The pill is 40 px tall with a radius of half its height, hugs its line up to 480 px, and hangs 8 px under the bar, centred on the bar’s output. It carries the frost rim. A failure’s pill takes frost raised until the danger ink reads on it, because red has no darker ink to take. It slides out from behind the bar’s glass in small time, 160 ms, and leaves the same way. A new message replaces the old one in place, and under reduced motion the pill crossfades for 120 ms. It takes no keyboard focus and no pointer input. *(new, rshell)*
- **Notifications.** Notifications stay frost cards, rounded rectangles at r 16 rather than pills, because they carry more than one line. Keep two full message lines available. Reserve a separate row for visible actions. A default body action takes no extra space. Resize the card, input region and blur together on replacement. *(new, rshell)*
- **Level controls.** The well header opens Sound or Displays. The track and thumb adjust the level. Raised wells use the button radius and retain the minimum inset radius. Active switches share the level fill. The system menu sliders and the OSD level meter share a track. A contact shadow sits 1 px below the track, with a 2 px blur and 23% opacity. The fill is the accent colour with 15% black at its lower edge and a 45% white sheen that fades from the top to the middle. High contrast uses a flat fill. Hovering anywhere on an enabled slider reveals its compact thumb glint. Within one thumb diameter, the glint follows the pointer. Farther away it rests toward the upper left. Leaving the slider fades it out. The thumb shadow tightens from a 3 px blur at y 1 px to a 2 px blur at y 0.5 px when pressed. Both use 13% black. They recede and shade toward the pressed side. Settings uses the same slider for opacity, minimum corner radius, and dock item count. The menu’s level wells use a thin, pale tint over the same compositor blur as the panel. A contact shadow keeps each well above the panel. The well keeps a faint bevel at rest and gains a brighter reflection on hover. The OSD and notification rims light up when the pointer is over their surfaces. *(new, rshell)*
- **Segmented controls.** A cool translucent track holds the choices. A pale highlight slides to the chosen segment. All labels use semibold weight so the track keeps its width. The chosen label uses dark blue ink. High contrast keeps the solid face and its accent edge. *(modern-controls-preview.html, right column)*
- **Segmented controls.** One highlight slides between selected segments and fits the new segment’s width. Under reduced motion the old and new highlights crossfade in place. *(new, rshell)*
- **Panels with fields.** A long-lived panel that holds fields, such as Settings, keeps its frost and uses ghost controls on it. A ghost control has no fill until hover, so its text sits on the frost and glass is never stacked on glass. *(new, rshell)*
- **Menu pages.** A page of the system menu, such as Settings or Clipboard history, emerges inside the menu’s one frost surface instead of opening a surface of its own. It grows from its control as a blob of that control’s focused fill at 35%, which thins out as the page settles, and its content has faded in by 85% of the emerge. Under reduced motion the page crossfades for the whole 120 ms. *(new, rshell)*
- **Greeter.** The greeter is a paper card on glass, or on the wallpaper when no glass is drawn. People type into it, so it is paper. *(new, rshell)*
- **Workspace drag pane.** While a window is dragged, the strip of workspace miniatures under the bar is see-through frost at 20%, because the compositor draws the dragged window below it. Its labels and window titles sit on frost, where their text reads by the contrast rule below, and the strip turns solid with frost when transparency is off. *(new, rshell)*
- **Blur.** The blur radius and saturation belong to the compositor (Hyprland’s `decoration:blur`). rshell asks for blur or no blur and never sets a radius. *(new, rshell)*
- **Edge refraction target.** The modern comparison uses a 6 px band inside the frost outline. It samples the backdrop up to 3 px outward, along the edge normal. The displacement and sample opacity follow the same quadratic falloff toward the interior. Maximum sample opacity is 51%. Follow the rounded corners through both adjoining edges. Leave the panel's center and the text untouched. Apply the effect through the shared glass and frost painters for panels, bars, docks, OSDs, and notifications.
- **Native refraction.** Use the output's actual wallpaper fit and the compositor layout that confirms the wallpaper is visible behind the edge. Reuse the decoded wallpaper and prepare the displaced edge off the UI thread. Use the existing rim and blur where the backdrop is unknown or a window covers the source or destination of a sample. Full refraction of live windows requires compositor support. Keep the effect off with reduced transparency, high contrast, and power saver.
- **Keyboard.** The bar stays out of Tab order. It is glanced at, and its panels also open from compositor shortcuts bound to `rshell launcher` and `rshell settings`. *(new, rshell)*
- **Contrast.** Glass and frost stay thin. A surface’s tint opacity rises only until the darkest ink, `#2E3436`, reaches 4.5:1 on it over the worst backdrop. Text keeps its designed ink where that reads. Where it does not, primary text takes the darkest ink and secondary text takes its surface’s primary ink, so the two then differ by size and weight alone. This departs from section 8, which raises the tint for every ink: that made frost 93% opaque and the bar 99%, and hid the blur. Two things are handled on their own. A failure written in the danger ink has no darker ink to take, so its frost rises until the red reads. A small accent mark on a control, such as the dock’s running dot, keeps the accent where it stands out at 3:1 and takes the darkest ink where it does not. Where rshell cannot know what is behind a surface, it assumes black to white, or the narrower range the token manifest names. When transparency is off, the tint is laid over the solid fallback instead, as far as the darkest ink needs. Control text is checked in every enabled state. A user’s opacity setting is a minimum. Contrast can raise it, and nothing lowers it. *(new, rshell)*
- **Measured backdrop.** rshell draws the wallpaper itself. Where it can prove that only the wallpaper is behind a surface, the worst backdrop is the wallpaper’s own colours there: the least and the greatest red, green and blue of every pixel, never an average, widened by what the compositor’s blur does to colours besides averaging them. The tint rises only as far as those colours need, and text keeps its designed ink wherever that reads over them. The proof holds while no window on a visible workspace and no drawn layer surface below the surface touches its rectangle, grown by the reach of the blur. The reach is 3·(size+1)·(2^passes − 1) + 2·2^passes px from Hyprland’s `decoration:blur:size` and `decoration:blur:passes`: 31 px at Hyprland’s defaults and 0 with blur off. With `decoration:blur:xray` on, the blur mixes in only the wallpaper, so only what lies under the surface itself counts. In every other case, and whenever rshell cannot know what is behind a surface, the surface keeps the assumed backdrop. The token manifest can turn the measuring off for every surface. *(new, rshell)*
- **Backdrop changes.** When a surface moves between the measured and the assumed backdrop, its tint follows over the medium duration (260 ms) on ease in-out, and as the 120 ms crossfade under reduced motion. The proof is about where the compositor has settled its windows, which rshell reads every 250 ms and after every compositor event. While the compositor animates a window across a surface, or for up to 250 ms plus the fade after a window moves, the tint can lag. *(new, rshell)*
- **Corners.** Use the component radii in §3. For an unclassified inset, subtract the padding from the outer radius and apply the 6 px minimum. Respect the user’s minimum and clamp to half the shorter side.

### 7.2 Desktop reference and acceptance criteria (v0.5)

Use [the desktop preview](desktop-preview.html) for composition and [the modern controls on the right](modern-controls-preview.html) for control behaviour. These are design targets. A matching token alone does not prove that a rendered component matches.

#### Material and controls

- Carry the active accent from §5.1 into the shared glass, utility, frost and well painters. Add a cool directional wash that is strongest at the upper left and fades toward the lower right. Derive the wash from the same accent. Keep paper and semantic inks independent.
- Keep more wallpaper detail visible through the panel. Compare on the same wallpaper at the same scale. Preserve the contrast floor in §7.1. Blend 24% of the unobstructed wallpaper beneath the frost tint. Fade into the refracted rim. Keep compositor blur alone under the face when a window overlaps the sample. Do not change the desktop’s global blur settings.
- Blend the rim into the face. Aim closer to the HTML than the original native outline. Keep a faint boundary on bright and dark backdrops, with no separate white stroke or heavy bottom seam. Carry the reflection continuously around all four corners. Retain the high-contrast outline.
- Match the visible HTML curves at 1× and fractional scale. Use 16 px panels, 14 px groups, 11 px fields, 10 px segments, buttons and wells, and 8 px bar chips. Clip the face, blur and reflection to the same curve. Keep the outside shadow clear of that clip.
- Use a 23 px semibold clock, 17 px page titles, 14 px semibold well labels, 13 px secondary text and 12 px labelled shortcut captions. Use tabular figures. Keep the hierarchy when contrast forces two roles to share an ink.
- Keep wells raised. Use the preview’s pale 24% face, shallow padding and short contact shadow (y 2 px, blur 5 px, 11%). Avoid a dark inset trough. Keep the shared 6 px gradient track, 18 px thumb and light track shadow from §7.1. Compare at equal levels.
- A press moves the existing reflection away from the point of pressure. Keep its colour. Tilt the label and icon with the face. Track a held drag and ease back on release. Apply the same rule to slider thumbs. Empty panel space uses 30% strength and moves the blur with the face. A child press never presses the panel too. This includes disabled controls, level well padding and text fields. The bar stays still. Compare matched pointer paths before changing travel or timing. Respect reduced motion.

#### Shell layout

- Size the system menu to its content within the work area. At 1280 × 720 with one display, show all primary actions without scrolling. Scroll only overflow. Use 16 px padding. Keep the panel edge continuous without a nub. Keep the trigger highlighted and emerge from it.
- In the header, group the time and date into one two-line calendar target. Place Notifications, Settings and Close beside it. Follow with Volume and Brightness. Use “Brightness” for one display and friendly names for several. Keep connector and backend details in Diagnostics.
- Give Wi-Fi, Bluetooth, Sound and Power four equal icon-and-label targets. Integrate status into those controls. Hide empty status rows. Group Sensors, Capture and Accessibility below a subtle rule. Keep Capture outside the wells. Keep the awake switch visible.
- Keep a stable footer with a lock icon and label, secondary utilities in the centre and Log Out at the end. Preserve all existing actions and keyboard access.
- Use a Settings list at narrow widths instead of wrapping tabs. Keep one Apply action for wallpaper. Make Fit subordinate to Static and Slideshow. Put capture targets before capture preferences. Show concise device failures and keep raw errors in Diagnostics.
- Place the launcher near the upper centre and keep its keyboard hint. Use the bar’s translucent selected face and clear icon weight from the preview. Preserve configurable modules.

#### Page hierarchy and scrolling

- Open Settings on a list of pages. Give each page a direct way back to the list. In Displays, show the current output and the available choices before explanatory text. In Wallpaper, show Static and Slideshow as modes of one task. Keep Fit secondary and use one Apply button.
- In Sound, group output and input separately. Use the shared level slider for output volume and microphone gain. Keep mute, device selection and refresh discrete. A drag updates only its own level. Confirm the final level with the audio service.
- Separate power profiles, session actions and system actions. Group sensor values by CPU, GPU, memory and network. Emphasise the readings. Separate animation tuning from diagnostic results in Information.
- Give the calendar month and weekday headings more weight. Keep navigation, today and upcoming events visible. In notification history, put the app above the stronger title, wrap the body and keep actions after the message. Preserve unread state and Do Not Disturb.
- Ease mouse wheel steps over the small motion duration. Accumulate repeated steps within the page bounds. Reverse from the visible position. Direct touch and precise trackpad input take over immediately. Keyboard focus must stay visible. Disable easing for reduced motion.

## 8. Accessibility and fallbacks

- **Contrast:** text on glass must reach 4.5:1 against the *worst* backdrop under it, not the average. If a user wallpaper breaks that, raise the tint opacity of the surface until it holds *(new)*.
- **Focus:** droplets use the two-ring focus in 4.2; rounded rectangles a 2 px accent ring at 60% with a 3 px gap; inputs a neutral paper edge at rest and an accent border plus a 2 px halo at 22% on focus.
- **Targets:** at least 28 px, 32 px preferred.
- **Modes:** reduced transparency, reduced motion, high contrast and power saver map to section 2.4 and section 6.5. If an app has a power-saver mode, tie glass blur to it.
- **Colour is never the only signal:** selection also hugs and goes bold; errors also carry an icon.
- **Keyboard:** every droplet and control is reachable by Tab; Enter or Space activates; Escape closes frost and returns focus to its source.
- **Assistive technology:** every custom control exposes a role, a name and its state.

## 9. Building Meniscus in Rust + GPUI (suite implementation direction)

The suite now targets Rust 2024 and GPUI. Keep the attention/material rule and the existing numeric tokens as the design specification; Qt Quick examples are historical prototypes, not a required runtime or portable API. For the initial crate implementation, evaluate the pinned GPUI Kit 0.9.0 family used by rshell, and verify the resolved GPUI package identity in Cargo.lock before combining components.

### 9.1 Ownership and dependency rules

Define immutable typed theme tokens (colors, spacing, radii, opacity, shadows and motion) independently of GPUI. GPUI view entities own interactive state, focus and rendering; domain/application structs remain plain Rust. A root theme provider resolves mode and accessibility overrides and exposes read-only values to views. The suite will now build a reusable meniscus-gpui crate as a dedicated first consumer-facing library. Keep its API intentionally small and ensure the launcher consumes it directly; validate the same components in rshell before widening the stable surface.

### 9.2 Surfaces, compositor and rendering

| Meniscus element | GPUI-oriented implementation and verification |
|---|---|
| Ambient / utility glass | Draw translucent tint, rims and content in GPUI. Background blur depends on compositor support; test Hyprland layer-shell behavior rather than claiming GPUI blurs wallpaper. |
| Paper | Use an opaque GPUI surface with the exact color, edge, radius and two-stage shadow tokens. Text input always uses paper. |
| Frost | A short-lived GPUI overlay/entity with focus scope, anchor geometry and a solid non-blur fallback. Hide on Escape and restore proper focus. |
| Droplet | Compose the eight visual layers using ordinary GPUI elements or a dedicated custom paint path only where necessary. Distinguish hover, pressed, focused, disabled, loading. |
| Selection / row | Use stable result IDs, a clear selection backdrop, bold label, keyboard action dispatch and scroll-to-selection; never key selection solely by row index. |
| Motion | Drive interruptible presentation state from a held entity/task. Profile any custom gradient/shader work, avoid animation requirements in the first functional vertical slice. |
| Wayland overlay | Treat layer-shell output selection, exclusive-zone and keyboard interactivity as platform integration requiring a real compositor test. A normal GPUI window is not proof of layer-shell support. |

### 9.3 Interaction contract

Use GPUI focus handles and key contexts. Preserve normal text input, IME composition, selection and clipboard behavior. Map navigation and activation to explicit actions rather than intercepting every key globally. A closed popup or launcher must stop receiving input; use compositor focus restoration and verify it with actual keyboard tests.

### 9.4 Token source and portability

Keep a human-reviewed token manifest (for example tokens.toml) with stable semantic names. rshell reads an optional `tokens.toml` beside its `shell.json` that overrides any token by its semantic name and is validated against this document’s rules. Apps can embed or consume the same values through Rust data types; any generated code must be reproducible and checked in or regenerated during a documented build step. No Qt dependency, QML module, Qt shader effect or JavaScript engine is required by the GPUI suite.

### 9.5 Release gates and performance

Check dark/light backgrounds, 4/3 and 5/3 scales, blur disabled, high contrast, reduced transparency, reduced motion and user-selected fonts. Screenshots are design evidence only: acceptance also requires keyboard navigation, screen-reader metadata where supported, correct focus cleanup, and measured cold-start and input latency on actual hardware. A solid fallback is mandatory if background blur is unavailable.

To check edge refraction, use a wallpaper with fine lines. Compare the modern HTML panel and the native panel on the same pattern. Check all four edges and both sides of each corner. In the native session, move a window under the edge and then away. The part of the rim that overlaps the window must fall back and recover when the wallpaper is visible again. Repeat on a scaled output and check the wallpaper fit and the reduced-transparency fallback.

### 9.6 First two consumers

rshell remains the practical GPUI/material reference. The standalone launcher is a second consumer: opaque query paper, utility-glass results, clear selected row, optional frost feedback and no mandatory hero animation. Keep launch and stdin-picker semantics separate from presentation. Publish an initial meniscus-gpui crate with stable tokens, paper and glass surfaces, a field, selectable rows and a small focusable picker container; extract additional components only after concrete demand.

## 10. Do and don’t

**Do**

- Decide the material from the attention rule before choosing colours.
- Let one droplet be the loudest object on screen.
- Use paper for anything people read or type into for minutes.
- Make transient things anchored, and let them leave the way they came.
- Keep layout identical across fallbacks.

**Don’t**

- Don’t make working surfaces translucent to look modern.
- Don’t use a droplet for a secondary action, a toggle, or a toolbar full of icons.
- Don’t stack glass on glass, or paper on paper without a shadow.
- Don’t animate paper for decoration, and don’t run motion that explains nothing.
- Don’t rely on blur being available.

## 11. Open questions and next steps

1. **Name.** ‘Meniscus’ is only a placeholder.
2. **Dark theme** is not designed. It needs a decision on what paper becomes at night and how glass tints, while droplets likely keep their light body.
3. **App identities:** a fixed language with one accent hue per app, while danger, success and warning stay constant.
4. **App icon language:** a rounded square with a droplet glint, or something more distinct.
5. **More components:** tables, trees with drag and drop, sub-menus, date pickers, a notification centre.
6. Build and verify a small Meniscus GPUI reference kit: theme tokens, paper, utility glass, droplet and focused picker field first.
7. **Real-wallpaper contrast tests** for glass text, and a check that the small (S 24) droplet stays legible.

## Appendix: the specimen sheets

| File | Contents | Notes |
|---|---|---|
| meniscus_1_foundations.svg | the attention rule, shape language, tokens | 1600×1270, 135 KB, no SVG filters |
| meniscus_2_components.svg | droplets and their anatomy and states, rounded rectangles, controls, paper surfaces, frost and dialog | 1600×1770, 262 KB, no SVG filters; popover backdrops are pre-blurred images |
| meniscus_3_motion.svg | the six motion studies, looping | 1600×960, 197 KB, SMIL; uses one blur-and-threshold filter for the merge and emerge studies; needs a browser to play |

Original specimen provenance: all three SVGs parsed as XML; the two static sheets rendered in resvg and the historical Qt SVG renderer; the motion sheet was inspected as still frames at ten points. This does NOT establish GPUI visual parity. The existing sheets remain design references and are not GPUI components.

## Appendix B: legacy Qt prototype, migration status and GPUI checks

Historical reference only: the earlier meniscus_qt_kit.zip contained Theme.qml, DropletButton.qml, RectButton.qml, Toggle.qml, demo.qml and test_kit.py. Its previous headless Qt 6.12 interaction tests are evidence for the original visual prototypes, not validation of the Rust/GPUI implementation.

| Status | Meaning |
|---|---|
| Preserved | Material taxonomy, color/radius/motion values, three SVG specimen sheets and the Qt prototype test observations. |
| Superseded | The Qt Quick module layout, Theme.qml as canonical token source, MultiEffect, ShaderEffectSource, Popup.Item and Qt-specific animation lifecycle. |
| Planned GPUI equivalents | Plain Rust theme tokens, GPUI entities/components, compositor-aware overlays, explicit focus/action contexts and optional custom paint/shaders after profiling. |
| Not yet verified | GPUI equivalence of droplet rendering, blur behind layer-shell windows, GNOME/KDE/Hyprland portability, reduced-motion behavior and accessibility on the actual target. |

## Appendix C: launcher specimen checklist

Launcher default: upper-centre compact picker on the focused display; immediate paper query focus; utility glass for results; distinct selected row and scroll feedback; legible empty/error states; Escape dismisses cleanly. Compare at 4/3 and 5/3 scale over bright and dark wallpaper and with blur disabled. Avoid treating any static SVG or screenshot as a functional test.

Implementation notes: GPUI Kit 0.9.0 is a project baseline, not a claim that its stock window API already exposes the necessary Wayland layer-shell protocol. Validate that integration explicitly and keep a normal-window diagnostic path separate from shipping acceptance.
