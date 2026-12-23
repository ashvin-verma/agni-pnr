// The LM chip's lamp line on its own (lm.v lm_disp): the unit test of the display and of
// the pad field. ld + t[4:0] show one more symbol; px are the lamps.
`include "lm_gen.vh"
module lmdisp #(parameter NCH = `LM_NCH)
  (input clk, input resetn, input ld, input [4:0] t, output [35*NCH-1:0] px);
  lm_disp #(.NCH(NCH), .PFX("lm")) d (.clk(clk), .resetn(resetn), .ld(ld), .t(t), .px(px));
endmodule
