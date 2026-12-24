(TRACE DRY RUN of mixed1.nc)
(Spindle stays OFF. Tool hovers 0.5 in above Z0. This file does not cut.)
(Cutting feeds are 0.75x the original.)
M5
M9
%
(Mixed test program, mm, arcs, G91, helix, probing)
G21 G90 G17
G53 G0 Z-5
G0 X10 Y10
G0 Z12.700
F225.0
G1 X40 Y10 F600.0 ; front edge
G2 X50 Y20 I0 J10
G3 X40 Y30 R10
G1 X10 Y30
G1 X10 Y10
G2 X10.000 I5 J0
G91
G0 X5 Y5
F150.0
G1 X10
G90
G18
G1 X30
G17
G92 G2 X0 Y0
G10 X0 L20 P1
G28
M5 M9
M30
%

