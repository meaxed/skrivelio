# Canvas Tools

This page documents the interactive canvas tools. The precision set square
(Geodreieck) is covered in detail below.

## Precision Set Square (Geodreieck)

The set square is an ephemeral precision drawing guide. It lives only in the
editor viewport: it is never saved into the document and never exported to PDF.
It is an isosceles right triangle whose hypotenuse is the measuring edge.

### Show, hide, and one-shot placement

| Action | Default shortcut | Description |
|---|---|---|
| Toggle Set Square | `G` | Shows or hides the set square. |
| Draw Set Square Once | `Ctrl+G` | Arms a one-shot placement gesture. |

`Ctrl+G` is a one-time mode:

- The **Ruler** toolbar button gets a red dashed outline while armed.
- The next left-button drag on the canvas places the set square.
- The press point becomes one end knob; the drag direction sets the rotation,
  and the drag distance sets the hypotenuse length.
- The set square previews live during the drag.
- Hold `Shift` during the drag to snap the placement rotation to 5° increments.
- If the drag is shorter than the minimum size, the minimum size is kept and
  only the rotation follows the drag.
- Releasing finishes placement and switches back to the **Pen** tool.
- Pressing another tool shortcut while armed switches to that tool and cancels
  the one-shot mode.
- Pressing `Ctrl+G` again, or pressing `Escape`, cancels the armed gesture.

The one-shot gesture only positions, rotates, and sizes the set square. It does
not create a line object.

### Size

- Default hypotenuse length: **18 cm**.
- Minimum: **10 cm**.
- Maximum: **60 cm**.
- Dragging either end knob resizes the set square. The opposite end stays
  anchored while the dragged knob follows the pointer.
- Short drags in one-shot mode or below-minimum knob drags clamp to the minimum
  size instead of making the tool unusable.

### Moving, rotating, and resizing

The set square has a knob at each end of the hypotenuse:

- Drag the body to move the whole tool.
- Drag either end knob to rotate and resize it.
- The end opposite the dragged knob stays fixed.
- Hold `Shift` while dragging a knob to snap rotation to **5° increments**.
- The angle can also be set exactly from the set-square toolbar row:
  - angle spin button,
  - quick buttons `0°`, `30°`, `45°`, `60°`, `90°`,
  - **Snap** toggle for edge snapping,
  - **Hide** button.

### Centred centimetre scale

The centimetre scale is centred on the hypotenuse:

```text
8  7  6  5  4  3  2  1  0  1  2  3  4  5  6  7  8
```

- `0` is the centre of the hypotenuse.
- Numbers increase in both directions.
- Ticks are marked every millimetre; every centimetre has a longer tick and a
  number.
- Labels rotate with the set square.

### Protractor and guide lines

The back of the triangle contains a semicircular protractor scale:

- Two reversed degree rows: `10, 20, … 170` and `170, 160, … 10`.
- `90` is printed once where the two rows meet.
- The protractor radius, tick lengths, label positions, and font size all scale
  with the set-square size (font size and tick lengths are capped for
  legibility).
- Guide lines run from the protractor centre for **45°**, **90°**, and **135°**,
  ending on the triangle legs and back apex.

### Snapping while drawing

The **Snap** toggle in the set-square toolbar row enables or disables set-square
snapping.

#### Sticky edge snapping

- The snap band extends **30 logical pixels** from the hypotenuse at any zoom.
- For the **Line**, **Arrow**, and **Pen** tools, starting a gesture inside that
  band locks the whole gesture to the hypotenuse.
- While locked, every pointer position is projected to the closest point on the
  hypotenuse, even if the pointer moves far away from the ruler.
- The start point is snapped to the edge, and the line/stroke is drawn to the
  projected position. Moving beyond either end clamps to the nearest endpoint.
- Holding `Shift` while edge-locked quantizes the projected position to whole
  millimetres. It does not rotate the already-projected endpoint away from the
  edge.
- Other drawing tools still snap the individual point under the pointer, but do
  not lock the whole gesture.

#### Drawing from the centred 0 mark

With the **Line** tool selected:

- Starting a drag inside the protractor half-disc (the area containing the
  `10, 20, …` degree scale) starts the line at the set square's centred `0 cm`
  mark instead of at the press point.
- The line direction follows the pointer, so any angle can be drawn directly
  from `0` without first placing a point at the zero mark.
- A click alone creates the line from `0` to the clicked position; dragging
  extends it.
- Starting inside the 30 px edge snap band takes priority and locks the line to
  the hypotenuse. The draw-from-zero mode applies farther inside the protractor
  area.
- `Shift` keeps the standard 15° line constraint when drawing from zero.

The live drawing HUD shows the current length in centimetres and the line angle
while drawing lines and arrows.
