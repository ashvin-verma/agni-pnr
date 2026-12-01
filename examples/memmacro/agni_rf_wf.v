// Behavioural model of the agni register-file macro, write-first, with the
// $mem_v2 port names (yosys `chtype -map $mem_v2 agni_rf_wf` keeps them).
// One write port (per-bit enable), RD_PORTS synchronous read ports on the
// write clock; a read of the word written at the same edge returns the new
// data. RD_EN gates the read register (the macro must reject RD_EN != 1).
module agni_rf_wf #(
  parameter MEMID = "", parameter integer SIZE = 32, parameter integer OFFSET = 0,
  parameter integer ABITS = 5, parameter integer WIDTH = 32, parameter INIT = 0,
  parameter integer RD_PORTS = 2, parameter RD_WIDE_CONTINUATION = 0,
  parameter RD_CLK_ENABLE = 0, parameter RD_CLK_POLARITY = 0,
  parameter RD_TRANSPARENCY_MASK = 0, parameter RD_COLLISION_X_MASK = 0,
  parameter RD_CE_OVER_SRST = 0, parameter RD_ARST_VALUE = 0, parameter RD_SRST_VALUE = 0,
  parameter RD_INIT_VALUE = 0,
  parameter integer WR_PORTS = 1, parameter WR_WIDE_CONTINUATION = 0,
  parameter WR_CLK_ENABLE = 0, parameter WR_CLK_POLARITY = 0, parameter WR_PRIORITY_MASK = 0
) (
  input [RD_PORTS-1:0] RD_CLK, input [RD_PORTS-1:0] RD_EN, input [RD_PORTS-1:0] RD_ARST,
  input [RD_PORTS-1:0] RD_SRST, input [RD_PORTS*ABITS-1:0] RD_ADDR,
  output reg [RD_PORTS*WIDTH-1:0] RD_DATA,
  input [WR_PORTS-1:0] WR_CLK, input [WR_PORTS*WIDTH-1:0] WR_EN,
  input [WR_PORTS*ABITS-1:0] WR_ADDR, input [WR_PORTS*WIDTH-1:0] WR_DATA
);
  reg [WIDTH-1:0] m [0:SIZE-1];
  integer p;
  always @(posedge WR_CLK[0]) begin
    m[WR_ADDR[ABITS-1:0]] = (m[WR_ADDR[ABITS-1:0]] & ~WR_EN[WIDTH-1:0]) | (WR_DATA[WIDTH-1:0] & WR_EN[WIDTH-1:0]);
    for (p = 0; p < RD_PORTS; p = p + 1)
      if (RD_EN[p]) RD_DATA[p*WIDTH +: WIDTH] <= m[RD_ADDR[p*ABITS +: ABITS]];
  end
endmodule
