; BitZero V2 - measure stock skew from a second corner (bore method, X/Y only)
; FIRST run "Probe corner" on the stock's front-left corner, so X0 Y0 is that corner.
; Then hook the BitZero over the FRONT-RIGHT corner (or the BACK-LEFT corner), lower the bit
; INSIDE the bore without touching it, router off, and run this.
; It finds the bore center the same way "Probe corner" does but does NOT change any zero.
; It prints the stock angle and the edge length in the console, and stores them in
; global.state.SKEW_DEG and global.state.SKEW_EDGE. Put the angle into Stock Rotate.
; Angle sign: positive = stock turned counter-clockwise seen from above
; (front edge rises toward the right, or left edge leans toward the right as it goes back).
%wait
%UNITS=modal.units, DISTANCE=modal.distance
%global.state = global.state || {}
M5
G21 G91
; X: touch left wall, then right wall, then go to the middle
G38.2 X-14.979 Y-0.785 F100
G4 P0.1
%LEFT_X = Number(posx)
G0 X0.999 Y0.052
G38.2 X14.979 Y0.785 F100
G4 P0.1
%RIGHT_X = Number(posx)
%CX = (LEFT_X + RIGHT_X) / 2
G90
G0 X[CX]
; Y: touch back wall, then front wall, then go to the middle
G91
G38.2 X-0.785 Y14.979 F100
G4 P0.1
%BACK_Y = Number(posy)
G0 X0.052 Y-0.999
G38.2 X0.785 Y-14.979 F100
G4 P0.1
%FRONT_Y = Number(posy)
%CY = (BACK_Y + FRONT_Y) / 2
G90
G0 Y[CY]
G4 P0.1
%wait
; Corner 2 is at (CX, CY) from corner 1. Mostly along X = front edge, mostly along Y = left edge.
%ALONG_X = Math.abs(CX) >= Math.abs(CY)
%SKEW = ALONG_X ? Math.atan2(CY, Math.abs(CX)) * 180 / Math.PI * (CX >= 0 ? 1 : -1) : Math.atan2(-CX, Math.abs(CY)) * 180 / Math.PI * (CY >= 0 ? 1 : -1)
%EDGE = Math.sqrt(CX * CX + CY * CY)
%global.state.SKEW_DEG = SKEW
%global.state.SKEW_EDGE = EDGE
(Corner 2 at X[CX.toFixed(3)] Y[CY.toFixed(3)] along the [ALONG_X ? 'front' : 'left'] edge)
(SKEW ANGLE [SKEW.toFixed(3)] deg  EDGE LENGTH [EDGE.toFixed(2)] mm)
(CHECK [EDGE < 25 ? 'EDGE TOO SHORT - was Probe corner run first?' : (Math.abs(SKEW) > 10 ? 'ANGLE OVER 10 DEG - check the setup' : 'looks reasonable')])
; Lift out of the bore
G91
G0 Z13
G90
%wait
[UNITS] [DISTANCE]
