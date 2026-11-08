// 8-bit shift register with shift-enable (no reset; power-up state is 0 in
// the gate-level and MCHPRS sims) — exercises $_DFFE_PP_.
module shift8e(
    input clk,
    input en,
    input din,
    output reg [7:0] q
);
    always @(posedge clk)
        if (en) q <= {q[6:0], din};
endmodule
