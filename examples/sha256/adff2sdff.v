// techmap: async-reset flops -> sync-reset flops (the cell library has no
// async reset). Reset keeps priority over enable.
module \$adff (CLK, ARST, D, Q);
 parameter WIDTH = 0; parameter CLK_POLARITY = 1; parameter ARST_POLARITY = 1; parameter ARST_VALUE = 0;
 input CLK, ARST; input [WIDTH-1:0] D; output [WIDTH-1:0] Q;
 \$sdff #(.WIDTH(WIDTH), .CLK_POLARITY(CLK_POLARITY), .SRST_POLARITY(ARST_POLARITY), .SRST_VALUE(ARST_VALUE))
  _TECHMAP_REPLACE_ (.CLK(CLK), .SRST(ARST), .D(D), .Q(Q));
endmodule
module \$adffe (CLK, ARST, EN, D, Q);
 parameter WIDTH = 0; parameter CLK_POLARITY = 1; parameter EN_POLARITY = 1; parameter ARST_POLARITY = 1; parameter ARST_VALUE = 0;
 input CLK, ARST, EN; input [WIDTH-1:0] D; output [WIDTH-1:0] Q;
 \$sdffe #(.WIDTH(WIDTH), .CLK_POLARITY(CLK_POLARITY), .EN_POLARITY(EN_POLARITY), .SRST_POLARITY(ARST_POLARITY), .SRST_VALUE(ARST_VALUE))
  _TECHMAP_REPLACE_ (.CLK(CLK), .SRST(ARST), .EN(EN), .D(D), .Q(Q));
endmodule
