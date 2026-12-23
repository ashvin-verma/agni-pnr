// agni_shift as a black box for synthesis: with synthesis.memories.shift: macro
// every instance becomes a shift loop macro. Instances must set L.
(* blackbox *)
module agni_shift #(
    parameter W = 8,
    parameter L = 16
) (
    input  wire         clk,
    input  wire         adv,
    input  wire [W-1:0] d,
    output wire [W-1:0] q
);
endmodule
