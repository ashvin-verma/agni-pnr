// Behavioural model of the libmap register-file macro (1 sync W, 2 sync R with enable).
module \$__AGNI_RF_SR_ #(parameter WIDTH = 32) (
  input PORT_W_CLK, input [4:0] PORT_W_ADDR, input [WIDTH-1:0] PORT_W_WR_DATA, input PORT_W_WR_EN,
  input PORT_R1_CLK, input [4:0] PORT_R1_ADDR, input PORT_R1_RD_EN, output reg [WIDTH-1:0] PORT_R1_RD_DATA,
  input PORT_R2_CLK, input [4:0] PORT_R2_ADDR, input PORT_R2_RD_EN, output reg [WIDTH-1:0] PORT_R2_RD_DATA);
  reg [WIDTH-1:0] m [0:31];
  always @(posedge PORT_W_CLK) if (PORT_W_WR_EN) m[PORT_W_ADDR] <= PORT_W_WR_DATA;
  always @(posedge PORT_R1_CLK) if (PORT_R1_RD_EN) PORT_R1_RD_DATA <= m[PORT_R1_ADDR];
  always @(posedge PORT_R2_CLK) if (PORT_R2_RD_EN) PORT_R2_RD_DATA <= m[PORT_R2_ADDR];
endmodule
