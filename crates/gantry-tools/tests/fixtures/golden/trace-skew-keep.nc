(TRACE DRY RUN)
(Spindle stays OFF. Tool hovers 0.5 in above Z0. This file does not cut.)
(Cutting feeds are the same as the original.)
M5
M9
; BitZero V2 - measure stock skew from a second corner (bore method, X/Y only)
; FIRST run "Probe corner" on the stock's front-left corner, so X0 Y0 is that corner.
; Then hook the BitZero over the FRONT-RIGHT corner (or the BACK-LEFT corner), lower the bit
; INSIDE the bore without touching it, router off, and run this.
; It finds the bore center the same way "Probe corner" does but does NOT change any zero.
; It prints the stock angle and the edge length in the console, and stores them in
; global.state.SKEW_DEG and global.state.SKEW_EDGE. Put the angle into Stock Rotate.
; Angle sign: positive = stock turned counter-clockwise seen from above
; (front edge rises toward the right, or left edge leans toward the right as it goes back).
M5
G21 G91
; X: touch left wall, then right wall, then go to the middle
(posx)
G90
G0 Z12.700
G91
G0 X1
(posx)
(LEFT_X + RIGHT_X)
G90
; Y: touch back wall, then front wall, then go to the middle
G91
(posy)
G0 Y-1
(posy)
(BACK_Y + FRONT_Y)
G90
; Corner 2 is at (CX, CY) from corner 1. Mostly along X = front edge, mostly along Y = left edge.
(CX)(CY)
N2 N2 (CY, Math.abs(CX))(CX >= 0 ? 1 : -1)(-CX, Math.abs(CY))(CY >= 0 ? 1 : -1)
(CX * CX + CY * CY)
(Corner 2 at X[CX.toFixed(3)] Y[CY.toFixed(3)] along the [ALONG_X ? 'front' : 'left'] edge)
(SKEW ANGLE [SKEW.toFixed(3)] deg  EDGE LENGTH [EDGE.toFixed(2)] mm)
(CHECK [EDGE < 25 ? 'EDGE TOO SHORT - was Probe corner run first?' : (Math.abs(SKEW) > 10 ? 'ANGLE OVER 10 DEG - check the setup' : 'looks reasonable')])
; Lift out of the bore
G91
G90

