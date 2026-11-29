module \$__AGNI_RF_AR_ #(parameter WIDTH = 32) (
  input PORT_W_CLK, input [4:0] PORT_W_ADDR, input [WIDTH-1:0] PORT_W_WR_DATA, input PORT_W_WR_EN,
  input [4:0] PORT_R1_ADDR, output [WIDTH-1:0] PORT_R1_RD_DATA, input [4:0] PORT_R2_ADDR, output [WIDTH-1:0] PORT_R2_RD_DATA);
  reg [WIDTH-1:0] m [0:31];
  always @(posedge PORT_W_CLK) if (PORT_W_WR_EN) m[PORT_W_ADDR] <= PORT_W_WR_DATA;
  assign PORT_R1_RD_DATA = m[PORT_R1_ADDR]; assign PORT_R2_RD_DATA = m[PORT_R2_ADDR];
endmodule
