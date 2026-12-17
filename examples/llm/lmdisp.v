// The LM chip's lamp line on its own (lm.v lm_disp): the unit test of the display and of
// the pad field. ld + t[4:0] push a symbol into an NCH-symbol register; px are the lamps.
`include "lm_gen.vh"
module lmdisp #(parameter NCH = `LM_NCH)
  (input clk, input resetn, input ld, input [4:0] t, output [35*NCH-1:0] px);
  reg [5*NCH-1:0] syms;
  always @(posedge clk)
    if (!resetn) syms <= {NCH{5'd`LM_PAD}};
    else if (ld) syms <= {syms[5*NCH-6:0], t};
  lm_disp #(.NCH(NCH), .PFX("lm")) d (.clk(clk), .syms(syms), .px(px));
endmodule
